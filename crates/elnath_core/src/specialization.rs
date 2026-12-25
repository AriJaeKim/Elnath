//! Pure-integer deterministic specialization engine:
//! - Extended Dedication Curve (`Lv 1..=10`) layered cleanly atop Gate 0B's
//!   frozen [`RulesRegistry`] and [`Disciplines`].
//! - Tier 1–10 class advancement with free Tier-1 switching (guarded by
//!   [`ActivityLock`], never resetting cooldowns or duplicating grants) and
//!   permanent Tier 2–10 advancement with explicit two-step confirmation.
//! - Dedication-gated off-spec parity modifiers (`mastery_boost_bps`,
//!   `forge_discount_bps`, `craft_band_bonus`) where specialists accelerate
//!   early while any dedicated off-spec character reaches the exact same ceiling.
//! - Bounded 3-slot [`FocusLoadout`] and auto-activated deterministic
//!   Cross-Discipline Synergies, including zero-code-edit support for data-only
//!   disciplines such as [`DISCIPLINE_HAIRSTYLING`].

use crate::{
    ClassDef, ClassId, DISCIPLINE_ALCHEMY, DISCIPLINE_COMBAT, DISCIPLINE_FORAGING,
    DISCIPLINE_SMITHING, DisciplineId, Disciplines, MAX_CLASS_TIER, MAX_CLASSES, RulesRegistry,
    SkillPrimitiveId,
};
use serde::de::{self, SeqAccess, Visitor};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeSet;
use std::fmt;

/// Highest level on the extended dedication curve.
pub const MAX_DEDICATION_LEVEL: u8 = 10;

/// Cumulative practice XP thresholds for dedication levels `1..=10`.
///
/// The first five entries (`[2, 5, 9, 14, 20]`) match Gate 0B's frozen MVP
/// discipline curve identically; levels `6..=10` extend dedication mastery
/// monotonically with pure integer thresholds.
pub const DEDICATION_LEVEL_XP: [u32; MAX_DEDICATION_LEVEL as usize] =
    [2, 5, 9, 14, 20, 30, 45, 65, 90, 120];

/// Highest class tier supported by the specialization advancement engine.
pub const MAX_SPECIALIZATION_CLASS_TIER: u8 = MAX_CLASS_TIER;

/// Maximum active discipline focus slots per character.
pub const MAX_FOCUS_SLOTS: usize = 3;

/// Minimum dedication level required in each focused discipline to activate a
/// cross-discipline synergy.
pub const SYNERGY_MIN_DEDICATION_LEVEL: u8 = 2;

/// Basis-point denominator (`10_000 bps = 100.00%`).
pub const BPS_DENOMINATOR: u16 = 10_000;

/// Shared ceiling for mastery boost in basis points (`2_500 bps = 25.00%`).
/// Reachable both by aligned specialists and by dedicated off-spec characters
/// at [`MAX_DEDICATION_LEVEL`].
pub const MAX_MASTERY_BOOST_BPS: u16 = 2_500;

/// Shared ceiling for forge cost discount in basis points (`2_000 bps = 20.00%`).
/// Reachable both by aligned specialists and by dedicated off-spec characters
/// at [`MAX_DEDICATION_LEVEL`].
pub const MAX_FORGE_DISCOUNT_BPS: u16 = 2_000;

/// Shared ceiling for integer craft quality band bonus (`+2` bands).
/// Reachable both by aligned specialists and by dedicated off-spec characters
/// through practice.
pub const MAX_CRAFT_BAND_BONUS: u8 = 2;

const MASTERY_BPS_PER_DEDICATION_LEVEL: u16 = 250;
const MASTERY_BPS_TIER1_AFFINITY: u16 = 250;
const MASTERY_BPS_TIER2_STEP: u16 = 125;
const MASTERY_BPS_FOCUS_SLOT: u16 = 150;

const FORGE_DISCOUNT_BPS_PER_DEDICATION_LEVEL: u16 = 200;
const FORGE_DISCOUNT_BPS_TIER1_AFFINITY: u16 = 200;
const FORGE_DISCOUNT_BPS_TIER2_STEP: u16 = 100;
const FORGE_DISCOUNT_BPS_FOCUS_SLOT: u16 = 100;

const MAX_AFFINITY_TIER_STEPS_ABOVE_T1: u8 = 4;

/// Active combat or crafting lock that blocks class switches, permanent class
/// advancement, and focus loadout respecs.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ActivityLock {
    #[default]
    None,
    Combat,
    Craft,
    CombatAndCraft,
}

impl ActivityLock {
    pub const fn from_flags(in_combat: bool, in_craft: bool) -> Self {
        match (in_combat, in_craft) {
            (false, false) => Self::None,
            (true, false) => Self::Combat,
            (false, true) => Self::Craft,
            (true, true) => Self::CombatAndCraft,
        }
    }

    pub const fn is_locked(self) -> bool {
        !matches!(self, Self::None)
    }

    pub const fn in_combat(self) -> bool {
        matches!(self, Self::Combat | Self::CombatAndCraft)
    }

    pub const fn in_craft(self) -> bool {
        matches!(self, Self::Craft | Self::CombatAndCraft)
    }
}

/// Typed rejection reasons for specialization XP, class, and focus operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpecializationError {
    UnknownDiscipline(DisciplineId),
    ZeroXpAmount,
    DisciplineCapacityExceeded,
    UnknownClass(ClassId),
    MissingClassRequirements(ClassId),
    ClassRequirementExceedsMaxDedication {
        class: ClassId,
        discipline: DisciplineId,
        required: u8,
        max_level: u8,
    },
    MissingParentClass {
        required: ClassId,
        current: Option<ClassId>,
    },
    InsufficientDisciplineLevel {
        discipline: DisciplineId,
        required: u8,
        current: u8,
    },
    ActivityLocked(ActivityLock),
    ConfirmationRequired,
    AlreadyAtTier2Plus,
    InvalidFocusSlot {
        slot: usize,
    },
    DuplicateFocusDiscipline(DisciplineId),
    FocusLoadoutFull,
}

impl SpecializationError {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::UnknownDiscipline(_) => "Unknown discipline",
            Self::ZeroXpAmount => "Discipline XP amount must be nonzero",
            Self::DisciplineCapacityExceeded => "Discipline capacity exceeded",
            Self::UnknownClass(_) => "Unknown class",
            Self::MissingClassRequirements(_) => {
                "Tier 2+ class definition must declare at least one discipline prerequisite"
            }
            Self::ClassRequirementExceedsMaxDedication { .. } => {
                "Class requirement level exceeds maximum dedication level"
            }
            Self::MissingParentClass { .. } => "Missing required parent class",
            Self::InsufficientDisciplineLevel { .. } => "Insufficient discipline level",
            Self::ActivityLocked(_) => "Cannot change specialization during combat or crafting",
            Self::ConfirmationRequired => "Permanent class advancement requires confirmation",
            Self::AlreadyAtTier2Plus => "Already permanently advanced to Tier 2 or higher",
            Self::InvalidFocusSlot { .. } => "Focus slot index out of bounds",
            Self::DuplicateFocusDiscipline(_) => "Discipline is already active in focus loadout",
            Self::FocusLoadoutFull => "Focus loadout has no empty slots",
        }
    }
}

impl fmt::Display for SpecializationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for SpecializationError {}

/// Derive the extended dedication level (`0..=10`) for raw cumulative `xp`.
pub fn dedication_level_for_xp(xp: u32) -> u8 {
    let mut level: u8 = 0;
    for &threshold in &DEDICATION_LEVEL_XP {
        if xp >= threshold {
            level = level.saturating_add(1);
        } else {
            break;
        }
    }
    level
}

/// Minimum cumulative XP required to reach `level` (`0..=10`), or `None` above
/// [`MAX_DEDICATION_LEVEL`].
pub const fn dedication_xp_for_level(level: u8) -> Option<u32> {
    if level == 0 {
        Some(0)
    } else if level <= MAX_DEDICATION_LEVEL {
        Some(DEDICATION_LEVEL_XP[(level - 1) as usize])
    } else {
        None
    }
}

/// Remaining XP required to reach the next dedication level, or `None` once
/// `xp` has reached [`MAX_DEDICATION_LEVEL`].
pub fn xp_to_next_dedication_level(xp: u32) -> Option<u32> {
    let current = dedication_level_for_xp(xp);
    let next = current.checked_add(1)?;
    let threshold = dedication_xp_for_level(next)?;
    Some(threshold.saturating_sub(xp))
}

/// Effective dedication level (`0..=10`) for `id` validated against `registry`.
///
/// For disciplines using Gate 0B's built-in 5-level prefix (`[2, 5, 9, 14, 20]`),
/// levels `6..=10` extend seamlessly along [`DEDICATION_LEVEL_XP`]. Disciplines
/// with custom authored curves follow their own [`crate::DisciplineDef::level_xp`]
/// capped at [`MAX_DEDICATION_LEVEL`].
pub fn discipline_dedication_level(
    disciplines: &Disciplines,
    id: DisciplineId,
    registry: &RulesRegistry,
) -> u8 {
    if id.0 == 0 {
        return 0;
    }
    let Some(def) = registry.discipline(id) else {
        return 0;
    };
    let xp = disciplines.xp(id);
    if def.level_xp.as_slice() == &DEDICATION_LEVEL_XP[..5] {
        dedication_level_for_xp(xp)
    } else {
        def.level_for_xp(xp).min(MAX_DEDICATION_LEVEL)
    }
}

/// Deterministic result of awarding practice XP to a discipline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisciplineXpAward {
    pub discipline: DisciplineId,
    pub previous_xp: u32,
    pub new_xp: u32,
    pub previous_level: u8,
    pub new_level: u8,
}

impl DisciplineXpAward {
    pub const fn levels_gained(self) -> u8 {
        self.new_level.saturating_sub(self.previous_level)
    }
}

/// Award `amount` XP to `id` using saturating pure-integer arithmetic against
/// `registry`. Rejects zero/unknown discipline IDs, zero XP amounts, and
/// exceeding [`crate::MAX_CHARACTER_DISCIPLINES`] without mutating `disciplines`.
pub fn award_discipline_xp(
    disciplines: &mut Disciplines,
    id: DisciplineId,
    amount: u32,
    registry: &RulesRegistry,
) -> Result<DisciplineXpAward, SpecializationError> {
    if id.0 == 0 || registry.discipline(id).is_none() {
        return Err(SpecializationError::UnknownDiscipline(id));
    }
    if amount == 0 {
        return Err(SpecializationError::ZeroXpAmount);
    }
    let previous_xp = disciplines.xp(id);
    let previous_level = discipline_dedication_level(disciplines, id, registry);
    let new_xp = disciplines
        .practise(id, amount, registry)
        .map_err(|_| SpecializationError::DisciplineCapacityExceeded)?;
    let new_level = discipline_dedication_level(disciplines, id, registry);
    Ok(DisciplineXpAward {
        discipline: id,
        previous_xp,
        new_xp,
        previous_level,
        new_level,
    })
}

/// Outcome of a completed Tier-1 switch or permanent Tier 2–10 advancement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassTransition {
    pub previous_class: Option<ClassId>,
    pub active_class: ClassId,
    pub tier: u8,
    pub permanent: bool,
    pub changed: bool,
    /// Class transitions never reset active skill or item cooldowns.
    pub resets_cooldowns: bool,
    /// Primitives newly unlocked for the first time on this character
    /// (deduplicated across prior Tier-1 switches).
    pub newly_granted_primitives: Vec<SkillPrimitiveId>,
}

/// Read-only preview of a validated class transition before confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassTransitionPreview {
    pub target_class: ClassId,
    pub tier: u8,
    pub requires_confirmation: bool,
    pub permanent: bool,
    pub newly_granted_primitives: Vec<SkillPrimitiveId>,
}

fn deserialize_bounded_lineage<'de, D>(d: D) -> Result<Vec<ClassId>, D::Error>
where
    D: Deserializer<'de>,
{
    struct LineageVisitor;
    impl<'de> Visitor<'de> for LineageVisitor {
        type Value = Vec<ClassId>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(
                f,
                "a sequence of at most {MAX_SPECIALIZATION_CLASS_TIER} class IDs"
            )
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let max = usize::from(MAX_SPECIALIZATION_CLASS_TIER);
            let mut out = Vec::new();
            while let Some(id) = seq.next_element::<ClassId>()? {
                if out.len() >= max {
                    return Err(de::Error::invalid_length(max + 1, &self));
                }
                out.push(id);
            }
            Ok(out)
        }
    }
    d.deserialize_seq(LineageVisitor)
}

fn deserialize_bounded_granted_classes<'de, D>(d: D) -> Result<BTreeSet<ClassId>, D::Error>
where
    D: Deserializer<'de>,
{
    struct GrantedVisitor;
    impl<'de> Visitor<'de> for GrantedVisitor {
        type Value = BTreeSet<ClassId>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "a set of at most {MAX_CLASSES} unique class IDs")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = BTreeSet::new();
            while let Some(id) = seq.next_element::<ClassId>()? {
                if out.len() >= MAX_CLASSES {
                    return Err(de::Error::invalid_length(MAX_CLASSES + 1, &self));
                }
                if !out.insert(id) {
                    return Err(de::Error::custom("duplicate granted class ID"));
                }
            }
            Ok(out)
        }
    }
    d.deserialize_seq(GrantedVisitor)
}

/// Per-character Tier 1–10 class progression state.
///
/// - Tier-1 classes can be switched freely when [`ActivityLock::None`], never
///   resetting cooldowns and never duplicating one-time class/primitive grants.
/// - Tiers 2–10 require permanent two-step confirmation (`confirm = true`),
///   matching `parent_class`, and meeting every [`crate::DisciplineRequirement`].
/// - Human-readable JSON omits default/empty fields; positional binary formats
///   always serialize every field in declaration order.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassProgress {
    #[serde(default)]
    active_class: Option<ClassId>,
    #[serde(default, deserialize_with = "deserialize_bounded_lineage")]
    permanent_lineage: Vec<ClassId>,
    #[serde(default, deserialize_with = "deserialize_bounded_granted_classes")]
    granted_classes: BTreeSet<ClassId>,
}

impl Serialize for ClassProgress {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let include_active = !s.is_human_readable() || self.active_class.is_some();
        let include_lineage = !s.is_human_readable() || !self.permanent_lineage.is_empty();
        let include_granted = !s.is_human_readable() || !self.granted_classes.is_empty();
        let fields = usize::from(include_active)
            + usize::from(include_lineage)
            + usize::from(include_granted);
        let mut st = s.serialize_struct("ClassProgress", fields)?;
        if include_active {
            st.serialize_field("active_class", &self.active_class)?;
        }
        if include_lineage {
            st.serialize_field("permanent_lineage", &self.permanent_lineage)?;
        }
        if include_granted {
            st.serialize_field("granted_classes", &self.granted_classes)?;
        }
        st.end()
    }
}

fn lookup_valid_class(id: ClassId, registry: &RulesRegistry) -> Option<&ClassDef> {
    if id.0 == 0 {
        return None;
    }
    let def = registry.class(id)?;
    if !(1..=MAX_SPECIALIZATION_CLASS_TIER).contains(&def.tier) {
        return None;
    }
    Some(def)
}

/// Validate all class definitions in `registry` against specialization engine
/// invariants, including rejecting any Tier 2+ class whose discipline
/// requirements list is empty or contains zero-level, unknown, or unreachable
/// (`> MAX_DEDICATION_LEVEL`) prerequisites.
pub fn validate_specialization_registry(
    registry: &RulesRegistry,
) -> Result<(), SpecializationError> {
    for (&key, def) in &registry.classes {
        if key.0 == 0 || key != def.id || !(1..=MAX_SPECIALIZATION_CLASS_TIER).contains(&def.tier) {
            return Err(SpecializationError::UnknownClass(key));
        }
        if def.tier == 1 {
            if def.parent_class.is_some() {
                return Err(SpecializationError::UnknownClass(def.id));
            }
        } else {
            let Some(parent_id) = def.parent_class else {
                return Err(SpecializationError::UnknownClass(def.id));
            };
            let Some(parent_def) = lookup_valid_class(parent_id, registry) else {
                return Err(SpecializationError::UnknownClass(def.id));
            };
            if parent_def.tier >= def.tier {
                return Err(SpecializationError::UnknownClass(def.id));
            }
            if def.requirements.is_empty() {
                return Err(SpecializationError::MissingClassRequirements(def.id));
            }
        }
        for req in &def.requirements {
            if req.discipline.0 == 0 || registry.discipline(req.discipline).is_none() {
                return Err(SpecializationError::UnknownDiscipline(req.discipline));
            }
            if req.min_level == 0 {
                return Err(SpecializationError::MissingClassRequirements(def.id));
            }
            if req.min_level > MAX_DEDICATION_LEVEL {
                return Err(SpecializationError::ClassRequirementExceedsMaxDedication {
                    class: def.id,
                    discipline: req.discipline,
                    required: req.min_level,
                    max_level: MAX_DEDICATION_LEVEL,
                });
            }
        }
    }
    Ok(())
}

impl ClassProgress {
    pub fn is_empty(&self) -> bool {
        self.active_class.is_none()
            && self.permanent_lineage.is_empty()
            && self.granted_classes.is_empty()
    }

    pub fn active_class(&self) -> Option<ClassId> {
        self.active_class
    }

    pub fn active_tier(&self, registry: &RulesRegistry) -> u8 {
        self.active_class
            .and_then(|id| lookup_valid_class(id, registry))
            .map_or(0, |def| def.tier)
    }

    pub fn is_locked_at_tier2_plus(&self, registry: &RulesRegistry) -> bool {
        !self.permanent_lineage.is_empty() || self.active_tier(registry) >= 2
    }

    pub fn permanent_lineage(&self) -> &[ClassId] {
        &self.permanent_lineage
    }

    pub fn granted_classes(&self) -> &BTreeSet<ClassId> {
        &self.granted_classes
    }

    pub fn has_claimed_grant(&self, id: ClassId) -> bool {
        self.granted_classes.contains(&id)
    }

    /// Primitives active for the current class and its ancestor chain.
    pub fn active_primitives(&self, registry: &RulesRegistry) -> BTreeSet<SkillPrimitiveId> {
        let mut out = BTreeSet::new();
        let mut cursor = self.active_class;
        let mut visited = 0u8;
        while let Some(id) = cursor {
            if visited >= MAX_SPECIALIZATION_CLASS_TIER {
                break;
            }
            visited = visited.saturating_add(1);
            let Some(def) = lookup_valid_class(id, registry) else {
                break;
            };
            for &primitive in &def.unlocked_primitives {
                out.insert(primitive);
            }
            cursor = def.parent_class;
        }
        out
    }

    /// Primitives already granted across all previously visited classes.
    fn previously_granted_primitives(
        &self,
        registry: &RulesRegistry,
    ) -> BTreeSet<SkillPrimitiveId> {
        let mut out = BTreeSet::new();
        for &class_id in &self.granted_classes {
            if let Some(def) = lookup_valid_class(class_id, registry) {
                for &primitive in &def.unlocked_primitives {
                    out.insert(primitive);
                }
            }
        }
        out
    }

    /// Highest aligned class tier (`0..=10`) the active class lineage holds for
    /// `discipline`, derived purely from [`RulesRegistry`] metadata (class
    /// requirements and unlocked primitives' disciplines).
    pub fn affinity_tier_for(&self, discipline: DisciplineId, registry: &RulesRegistry) -> u8 {
        if discipline.0 == 0 || registry.discipline(discipline).is_none() {
            return 0;
        }
        let mut best_tier = 0u8;
        let mut cursor = self.active_class;
        let mut visited = 0u8;
        while let Some(class_id) = cursor {
            if visited >= MAX_SPECIALIZATION_CLASS_TIER {
                break;
            }
            visited = visited.saturating_add(1);
            let Some(def) = lookup_valid_class(class_id, registry) else {
                break;
            };
            let matches_requirement = def
                .requirements
                .iter()
                .any(|req| req.discipline == discipline);
            let matches_primitive = def.unlocked_primitives.iter().any(|&prim_id| {
                registry
                    .primitive(prim_id)
                    .is_some_and(|prim| prim.discipline == discipline)
            });
            if matches_requirement || matches_primitive {
                best_tier = best_tier.max(def.tier);
            }
            cursor = def.parent_class;
        }
        best_tier
    }

    fn validate_transition<'a>(
        &self,
        target: ClassId,
        disciplines: &Disciplines,
        activity_lock: ActivityLock,
        registry: &'a RulesRegistry,
    ) -> Result<&'a ClassDef, SpecializationError> {
        if activity_lock.is_locked() {
            return Err(SpecializationError::ActivityLocked(activity_lock));
        }
        let target_def = lookup_valid_class(target, registry)
            .ok_or(SpecializationError::UnknownClass(target))?;

        let current_tier = self.active_tier(registry);
        let locked_tier2_plus = self.is_locked_at_tier2_plus(registry);

        if target_def.tier == 1 {
            if target_def.parent_class.is_some() {
                return Err(SpecializationError::UnknownClass(target));
            }
            if locked_tier2_plus {
                return Err(SpecializationError::AlreadyAtTier2Plus);
            }
        } else {
            if locked_tier2_plus && target_def.tier <= current_tier {
                return Err(SpecializationError::AlreadyAtTier2Plus);
            }
            let Some(parent_id) = target_def.parent_class else {
                return Err(SpecializationError::UnknownClass(target));
            };
            let Some(parent_def) = lookup_valid_class(parent_id, registry) else {
                return Err(SpecializationError::UnknownClass(target));
            };
            if parent_def.tier >= target_def.tier {
                return Err(SpecializationError::UnknownClass(target));
            }
            if target_def.requirements.is_empty() {
                return Err(SpecializationError::MissingClassRequirements(target));
            }
            if self.active_class != Some(parent_id) {
                return Err(SpecializationError::MissingParentClass {
                    required: parent_id,
                    current: self.active_class,
                });
            }
        }

        for req in &target_def.requirements {
            if req.discipline.0 == 0 || registry.discipline(req.discipline).is_none() {
                return Err(SpecializationError::UnknownDiscipline(req.discipline));
            }
            if req.min_level == 0 {
                return Err(SpecializationError::MissingClassRequirements(target));
            }
            if req.min_level > MAX_DEDICATION_LEVEL {
                return Err(SpecializationError::ClassRequirementExceedsMaxDedication {
                    class: target,
                    discipline: req.discipline,
                    required: req.min_level,
                    max_level: MAX_DEDICATION_LEVEL,
                });
            }
            let current = discipline_dedication_level(disciplines, req.discipline, registry);
            if current < req.min_level {
                return Err(SpecializationError::InsufficientDisciplineLevel {
                    discipline: req.discipline,
                    required: req.min_level,
                    current,
                });
            }
        }

        Ok(target_def)
    }

    /// Preview a Tier-1 switch or Tier 2–10 advancement without mutating state.
    pub fn preview_transition(
        &self,
        target: ClassId,
        disciplines: &Disciplines,
        activity_lock: ActivityLock,
        registry: &RulesRegistry,
    ) -> Result<ClassTransitionPreview, SpecializationError> {
        let target_def = self.validate_transition(target, disciplines, activity_lock, registry)?;
        let newly_granted_primitives = self.compute_new_grants(target_def, registry);
        let permanent = target_def.tier >= 2;
        Ok(ClassTransitionPreview {
            target_class: target,
            tier: target_def.tier,
            requires_confirmation: permanent,
            permanent,
            newly_granted_primitives,
        })
    }

    fn compute_new_grants(
        &self,
        target_def: &ClassDef,
        registry: &RulesRegistry,
    ) -> Vec<SkillPrimitiveId> {
        if self.granted_classes.contains(&target_def.id) {
            return Vec::new();
        }
        let already_granted = self.previously_granted_primitives(registry);
        let mut newly = Vec::new();
        let mut seen = BTreeSet::new();
        for &primitive in &target_def.unlocked_primitives {
            if !already_granted.contains(&primitive) && seen.insert(primitive) {
                newly.push(primitive);
            }
        }
        newly
    }

    /// Freely select or switch to a Tier-1 starter class while unlocked.
    /// Rejects Tier 2+ targets (which require explicit confirmation via
    /// [`Self::advance_class`]) and rejects any switch once permanently at Tier 2+.
    pub fn switch_tier1(
        &mut self,
        target: ClassId,
        disciplines: &Disciplines,
        activity_lock: ActivityLock,
        registry: &RulesRegistry,
    ) -> Result<ClassTransition, SpecializationError> {
        self.advance_class(target, disciplines, activity_lock, false, registry)
    }

    /// Execute a Tier-1 free switch (`confirm` ignored) or a permanent Tier 2–10
    /// advancement (`confirm == true` required). Never resets cooldowns and never
    /// duplicates one-time primitive grants.
    pub fn advance_class(
        &mut self,
        target: ClassId,
        disciplines: &Disciplines,
        activity_lock: ActivityLock,
        confirm: bool,
        registry: &RulesRegistry,
    ) -> Result<ClassTransition, SpecializationError> {
        let target_def = self.validate_transition(target, disciplines, activity_lock, registry)?;
        let permanent = target_def.tier >= 2;
        if permanent && !confirm {
            return Err(SpecializationError::ConfirmationRequired);
        }

        let previous_class = self.active_class;
        let changed = previous_class != Some(target);
        let newly_granted_primitives = self.compute_new_grants(target_def, registry);

        if permanent {
            if self.permanent_lineage.is_empty()
                && let Some(parent_id) = target_def.parent_class
            {
                self.permanent_lineage.push(parent_id);
            }
            self.permanent_lineage.push(target);
        }
        self.active_class = Some(target);
        self.granted_classes.insert(target);

        Ok(ClassTransition {
            previous_class,
            active_class: target,
            tier: target_def.tier,
            permanent,
            changed,
            resets_cooldowns: false,
            newly_granted_primitives,
        })
    }

    /// Validate against the built-in MVP rules registry.
    pub fn valid(&self, disciplines: &Disciplines) -> bool {
        self.valid_with_rules(disciplines, RulesRegistry::builtin())
    }

    /// Validate structural integrity, parent-chain continuity, grant consistency,
    /// and discipline prerequisites against `disciplines` and `registry`.
    pub fn valid_with_rules(&self, disciplines: &Disciplines, registry: &RulesRegistry) -> bool {
        if self.permanent_lineage.len() > usize::from(MAX_SPECIALIZATION_CLASS_TIER)
            || self.granted_classes.len() > MAX_CLASSES
        {
            return false;
        }

        for &id in &self.granted_classes {
            if lookup_valid_class(id, registry).is_none() {
                return false;
            }
        }

        let Some(active_id) = self.active_class else {
            return self.permanent_lineage.is_empty() && self.granted_classes.is_empty();
        };

        let Some(active_def) = lookup_valid_class(active_id, registry) else {
            return false;
        };
        if !self.granted_classes.contains(&active_id) {
            return false;
        }

        if !requirements_met(active_def, disciplines, registry) {
            return false;
        }

        if active_def.tier == 1 {
            if active_def.parent_class.is_some() || !self.permanent_lineage.is_empty() {
                return false;
            }
            return self.granted_classes.iter().all(|&id| {
                lookup_valid_class(id, registry).is_some_and(|def| {
                    def.tier == 1
                        && def.parent_class.is_none()
                        && requirements_met(def, disciplines, registry)
                })
            });
        }

        // Active class is Tier 2..=10: lineage must be a valid chain from Tier 1 to active_id.
        if self.permanent_lineage.len() < 2 || self.permanent_lineage.last() != Some(&active_id) {
            return false;
        }

        let mut lineage_set = BTreeSet::new();
        let mut prev_def: Option<&ClassDef> = None;
        for &id in &self.permanent_lineage {
            if !lineage_set.insert(id) || !self.granted_classes.contains(&id) {
                return false;
            }
            let Some(def) = lookup_valid_class(id, registry) else {
                return false;
            };
            if !requirements_met(def, disciplines, registry) {
                return false;
            }
            match prev_def {
                None => {
                    if def.tier != 1 || def.parent_class.is_some() {
                        return false;
                    }
                }
                Some(prev) => {
                    if def.tier <= prev.tier || def.parent_class != Some(prev.id) {
                        return false;
                    }
                }
            }
            prev_def = Some(def);
        }

        // No Tier-2+ class outside the active permanent lineage may be granted,
        // and every previously granted Tier-1 class must also satisfy its
        // structural invariants and discipline prerequisites.
        self.granted_classes.iter().all(|&id| {
            lookup_valid_class(id, registry).is_some_and(|def| {
                if lineage_set.contains(&id) {
                    true
                } else {
                    def.tier == 1
                        && def.parent_class.is_none()
                        && requirements_met(def, disciplines, registry)
                }
            })
        })
    }
}

fn requirements_met(def: &ClassDef, disciplines: &Disciplines, registry: &RulesRegistry) -> bool {
    if def.tier >= 2 && def.requirements.is_empty() {
        return false;
    }
    def.requirements.iter().all(|req| {
        req.discipline.0 != 0
            && (1..=MAX_DEDICATION_LEVEL).contains(&req.min_level)
            && registry.discipline(req.discipline).is_some()
            && discipline_dedication_level(disciplines, req.discipline, registry) >= req.min_level
    })
}

/// Bounded 3-slot active discipline focus loadout.
///
/// Rejects unknown/zero discipline IDs, duplicate slots, and respecs while
/// locked in combat or crafting. Human-readable JSON omits empty loadouts as
/// `{}`; positional binary formats always serialize all 3 slots in order.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FocusLoadout {
    #[serde(default)]
    slots: [Option<DisciplineId>; MAX_FOCUS_SLOTS],
}

impl Serialize for FocusLoadout {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let include_slots = !s.is_human_readable() || !self.is_empty();
        let mut st = s.serialize_struct("FocusLoadout", usize::from(include_slots))?;
        if include_slots {
            st.serialize_field("slots", &self.slots)?;
        }
        st.end()
    }
}

impl FocusLoadout {
    pub const fn new() -> Self {
        Self {
            slots: [None; MAX_FOCUS_SLOTS],
        }
    }

    pub const fn slots(&self) -> &[Option<DisciplineId>; MAX_FOCUS_SLOTS] {
        &self.slots
    }

    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }

    pub fn len(&self) -> usize {
        self.slots.iter().filter(|slot| slot.is_some()).count()
    }

    pub fn contains(&self, id: DisciplineId) -> bool {
        self.slots.contains(&Some(id))
    }

    pub fn active_disciplines(&self) -> impl Iterator<Item = DisciplineId> + '_ {
        self.slots.iter().copied().flatten()
    }

    /// Set or clear one focus slot (`0..MAX_FOCUS_SLOTS`).
    pub fn set_slot(
        &mut self,
        slot: usize,
        discipline: Option<DisciplineId>,
        activity_lock: ActivityLock,
        registry: &RulesRegistry,
    ) -> Result<(), SpecializationError> {
        if activity_lock.is_locked() {
            return Err(SpecializationError::ActivityLocked(activity_lock));
        }
        if slot >= MAX_FOCUS_SLOTS {
            return Err(SpecializationError::InvalidFocusSlot { slot });
        }
        if let Some(id) = discipline {
            if id.0 == 0 || registry.discipline(id).is_none() {
                return Err(SpecializationError::UnknownDiscipline(id));
            }
            for (idx, existing) in self.slots.iter().enumerate() {
                if idx != slot && *existing == Some(id) {
                    return Err(SpecializationError::DuplicateFocusDiscipline(id));
                }
            }
        }
        self.slots[slot] = discipline;
        Ok(())
    }

    /// Atomically replace all 3 focus slots after validating lock, registry
    /// membership, and uniqueness.
    pub fn set_all(
        &mut self,
        slots: [Option<DisciplineId>; MAX_FOCUS_SLOTS],
        activity_lock: ActivityLock,
        registry: &RulesRegistry,
    ) -> Result<(), SpecializationError> {
        if activity_lock.is_locked() {
            return Err(SpecializationError::ActivityLocked(activity_lock));
        }
        for (i, slot) in slots.iter().enumerate() {
            if let Some(id) = *slot {
                if id.0 == 0 || registry.discipline(id).is_none() {
                    return Err(SpecializationError::UnknownDiscipline(id));
                }
                for other in slots.iter().skip(i + 1) {
                    if *other == Some(id) {
                        return Err(SpecializationError::DuplicateFocusDiscipline(id));
                    }
                }
            }
        }
        self.slots = slots;
        Ok(())
    }

    /// Set or clear slot 0 (primary focus slot, matching single-discipline
    /// `SetFocus` intents).
    pub fn set_primary(
        &mut self,
        discipline: Option<DisciplineId>,
        activity_lock: ActivityLock,
        registry: &RulesRegistry,
    ) -> Result<(), SpecializationError> {
        self.set_slot(0, discipline, activity_lock, registry)
    }

    /// Equip `id` into the first free slot, returning its slot index.
    pub fn equip(
        &mut self,
        id: DisciplineId,
        activity_lock: ActivityLock,
        registry: &RulesRegistry,
    ) -> Result<usize, SpecializationError> {
        if activity_lock.is_locked() {
            return Err(SpecializationError::ActivityLocked(activity_lock));
        }
        if id.0 == 0 || registry.discipline(id).is_none() {
            return Err(SpecializationError::UnknownDiscipline(id));
        }
        if self.contains(id) {
            return Err(SpecializationError::DuplicateFocusDiscipline(id));
        }
        let Some(slot) = self.slots.iter().position(Option::is_none) else {
            return Err(SpecializationError::FocusLoadoutFull);
        };
        self.slots[slot] = Some(id);
        Ok(slot)
    }

    /// Remove `id` from whichever slot holds it. Returns `true` if removed.
    pub fn unequip(
        &mut self,
        id: DisciplineId,
        activity_lock: ActivityLock,
    ) -> Result<bool, SpecializationError> {
        if activity_lock.is_locked() {
            return Err(SpecializationError::ActivityLocked(activity_lock));
        }
        if let Some(slot) = self.slots.iter().position(|&s| s == Some(id)) {
            self.slots[slot] = None;
            return Ok(true);
        }
        Ok(false)
    }

    /// Clear all focus slots while unlocked.
    pub fn clear(&mut self, activity_lock: ActivityLock) -> Result<(), SpecializationError> {
        if activity_lock.is_locked() {
            return Err(SpecializationError::ActivityLocked(activity_lock));
        }
        self.slots = [None; MAX_FOCUS_SLOTS];
        Ok(())
    }

    /// Validate against the built-in MVP rules registry.
    pub fn valid(&self) -> bool {
        self.valid_with_rules(RulesRegistry::builtin())
    }

    /// Validate that every occupied slot holds a distinct, nonzero, registered
    /// discipline ID.
    pub fn valid_with_rules(&self, registry: &RulesRegistry) -> bool {
        for (i, slot) in self.slots.iter().enumerate() {
            if let Some(id) = *slot {
                if id.0 == 0 || registry.discipline(id).is_none() {
                    return false;
                }
                for other in self.slots.iter().skip(i + 1) {
                    if *other == Some(id) {
                        return false;
                    }
                }
            }
        }
        true
    }
}

/// Canonical identifier for an auto-activated cross-discipline synergy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SynergyKind {
    /// `Smithing + Alchemy`
    AlchemicalTempering,
    /// `Smithing + Combat`
    BattleForged,
    /// `Foraging + Alchemy`
    BotanicalDistillation,
    /// `Foraging + Smithing`
    ProspectorSmelt,
    /// `Alchemy + Combat`
    ElixirDuelist,
    /// `Foraging + Combat`
    FrontierTracker,
    /// Automatic data-only synergy for any registered non-core or extended
    /// discipline pair (e.g., `Hairstyling` or future JSON-only disciplines)
    /// requiring zero enum or code edits.
    DataDrivenResonance,
}

impl SynergyKind {
    pub const fn slug(self) -> &'static str {
        match self {
            Self::AlchemicalTempering => "alchemical_tempering",
            Self::BattleForged => "battle_forged",
            Self::BotanicalDistillation => "botanical_distillation",
            Self::ProspectorSmelt => "prospector_smelt",
            Self::ElixirDuelist => "elixir_duelist",
            Self::FrontierTracker => "frontier_tracker",
            Self::DataDrivenResonance => "data_driven_resonance",
        }
    }
}

/// One active cross-discipline synergy evaluated purely from
/// `(Disciplines, FocusLoadout, RulesRegistry)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActiveSynergy {
    pub kind: SynergyKind,
    /// Canonical ordered discipline pair (`pair.0 < pair.1`).
    pub pair: (DisciplineId, DisciplineId),
    /// Synergy potency tier (`1..=3`), scaled monotonically from the lower
    /// dedication level of the pair.
    pub tier: u8,
    pub mastery_boost_bps: u16,
    pub forge_discount_bps: u16,
    pub craft_band_bonus: u8,
}

impl ActiveSynergy {
    pub const fn applies_to(self, discipline: DisciplineId) -> bool {
        self.pair.0.0 == discipline.0 || self.pair.1.0 == discipline.0
    }
}

const fn canonical_pair(a: DisciplineId, b: DisciplineId) -> (DisciplineId, DisciplineId) {
    if a.0 <= b.0 { (a, b) } else { (b, a) }
}

/// Map the minimum dedication level of a focused pair to a synergy tier (`0..=3`).
pub const fn synergy_tier_for_min_level(min_level: u8) -> u8 {
    if min_level < SYNERGY_MIN_DEDICATION_LEVEL {
        0
    } else if min_level < 5 {
        1
    } else if min_level < 8 {
        2
    } else {
        3
    }
}

fn build_pair_synergy(pair: (DisciplineId, DisciplineId), tier: u8) -> ActiveSynergy {
    let t = u16::from(tier);
    let (kind, mastery_boost_bps, forge_discount_bps, craft_band_bonus) = match pair {
        p if p == canonical_pair(DISCIPLINE_SMITHING, DISCIPLINE_ALCHEMY) => (
            SynergyKind::AlchemicalTempering,
            150u16.saturating_mul(t),
            150u16.saturating_mul(t),
            u8::from(tier >= 2),
        ),
        p if p == canonical_pair(DISCIPLINE_SMITHING, DISCIPLINE_COMBAT) => (
            SynergyKind::BattleForged,
            175u16.saturating_mul(t),
            100u16.saturating_mul(t),
            0,
        ),
        p if p == canonical_pair(DISCIPLINE_FORAGING, DISCIPLINE_ALCHEMY) => (
            SynergyKind::BotanicalDistillation,
            150u16.saturating_mul(t),
            100u16.saturating_mul(t),
            u8::from(tier >= 2),
        ),
        p if p == canonical_pair(DISCIPLINE_FORAGING, DISCIPLINE_SMITHING) => (
            SynergyKind::ProspectorSmelt,
            125u16.saturating_mul(t),
            150u16.saturating_mul(t),
            0,
        ),
        p if p == canonical_pair(DISCIPLINE_ALCHEMY, DISCIPLINE_COMBAT) => {
            (SynergyKind::ElixirDuelist, 150u16.saturating_mul(t), 0, 0)
        }
        p if p == canonical_pair(DISCIPLINE_FORAGING, DISCIPLINE_COMBAT) => {
            (SynergyKind::FrontierTracker, 125u16.saturating_mul(t), 0, 0)
        }
        _ => (
            SynergyKind::DataDrivenResonance,
            100u16.saturating_mul(t),
            75u16.saturating_mul(t),
            u8::from(tier >= 2),
        ),
    };

    ActiveSynergy {
        kind,
        pair,
        tier,
        mastery_boost_bps: mastery_boost_bps.min(MAX_MASTERY_BOOST_BPS),
        forge_discount_bps: forge_discount_bps.min(MAX_FORGE_DISCOUNT_BPS),
        craft_band_bonus: craft_band_bonus.min(MAX_CRAFT_BAND_BONUS),
    }
}

/// Stack-allocated zero-heap evaluator returning `(synergies, count)` in
/// canonical ascending `pair` order.
fn evaluate_synergies_stack(
    disciplines: &Disciplines,
    focus: &FocusLoadout,
    registry: &RulesRegistry,
) -> ([Option<ActiveSynergy>; MAX_FOCUS_SLOTS], usize) {
    let mut valid_ids = [DisciplineId(0); MAX_FOCUS_SLOTS];
    let mut count = 0usize;
    for id in focus.active_disciplines() {
        if id.0 == 0 || registry.discipline(id).is_none() {
            continue;
        }
        if valid_ids[..count].contains(&id) {
            continue;
        }
        valid_ids[count] = id;
        count += 1;
    }
    valid_ids[..count].sort_unstable();

    let mut out = [None; MAX_FOCUS_SLOTS];
    let mut out_len = 0usize;
    for i in 0..count {
        let a = valid_ids[i];
        let lvl_a = discipline_dedication_level(disciplines, a, registry);
        for &b in &valid_ids[(i + 1)..count] {
            let lvl_b = discipline_dedication_level(disciplines, b, registry);
            let tier = synergy_tier_for_min_level(lvl_a.min(lvl_b));
            if tier > 0 && out_len < MAX_FOCUS_SLOTS {
                out[out_len] = Some(build_pair_synergy((a, b), tier));
                out_len += 1;
            }
        }
    }
    (out, out_len)
}

/// Deterministically evaluate all active cross-discipline synergies purely from
/// `(disciplines, focus, registry)`.
///
/// Results are ordered canonically by ascending `pair`. Because `FocusLoadout`
/// holds at most 3 slots, at most 3 pairwise synergies can activate at once.
/// Unknown or duplicate focus entries are ignored safely without panicking.
pub fn evaluate_synergies(
    disciplines: &Disciplines,
    focus: &FocusLoadout,
    registry: &RulesRegistry,
) -> Vec<ActiveSynergy> {
    let (slots, len) = evaluate_synergies_stack(disciplines, focus, registry);
    let mut active = Vec::with_capacity(len);
    for syn in slots.into_iter().take(len).flatten() {
        active.push(syn);
    }
    active
}

/// Deterministic integer specialization modifiers for one discipline.
///
/// Embodies dedication-gated off-spec parity: aligned classes and focus slots
/// accelerate progression at lower dedication levels, while any off-spec
/// character who reaches [`MAX_DEDICATION_LEVEL`] attains the exact same
/// `mastery_boost_bps`, `forge_discount_bps`, and `craft_band_bonus` ceilings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisciplineModifiers {
    pub discipline: DisciplineId,
    pub dedication_level: u8,
    pub class_affinity_tier: u8,
    pub focused: bool,
    pub mastery_boost_bps: u16,
    pub forge_discount_bps: u16,
    pub craft_band_bonus: u8,
}

/// Compute deterministic integer modifiers for `discipline` against
/// `(disciplines, class_progress, focus, registry)`.
///
/// Returns zeroed modifiers for unknown or zero discipline IDs.
pub fn compute_discipline_modifiers(
    discipline: DisciplineId,
    disciplines: &Disciplines,
    class_progress: &ClassProgress,
    focus: &FocusLoadout,
    registry: &RulesRegistry,
) -> DisciplineModifiers {
    if discipline.0 == 0 || registry.discipline(discipline).is_none() {
        return DisciplineModifiers {
            discipline,
            dedication_level: 0,
            class_affinity_tier: 0,
            focused: false,
            mastery_boost_bps: 0,
            forge_discount_bps: 0,
            craft_band_bonus: 0,
        };
    }

    let dedication_level = discipline_dedication_level(disciplines, discipline, registry);
    let class_affinity_tier = class_progress.affinity_tier_for(discipline, registry);
    let focused = focus.contains(discipline);
    let (synergy_slots, synergy_len) = evaluate_synergies_stack(disciplines, focus, registry);

    let mut synergy_mastery_bps = 0u16;
    let mut synergy_forge_bps = 0u16;
    let mut synergy_band_bonus = 0u8;
    for syn in synergy_slots.iter().take(synergy_len).flatten() {
        if syn.applies_to(discipline) {
            synergy_mastery_bps = synergy_mastery_bps.saturating_add(syn.mastery_boost_bps);
            synergy_forge_bps = synergy_forge_bps.saturating_add(syn.forge_discount_bps);
            synergy_band_bonus = synergy_band_bonus.saturating_add(syn.craft_band_bonus);
        }
    }

    let affinity_mastery_bps = match class_affinity_tier {
        0 => 0,
        1 => MASTERY_BPS_TIER1_AFFINITY,
        t => MASTERY_BPS_TIER1_AFFINITY.saturating_add(
            u16::from((t - 1).min(MAX_AFFINITY_TIER_STEPS_ABOVE_T1))
                .saturating_mul(MASTERY_BPS_TIER2_STEP),
        ),
    };
    let focus_mastery_bps = if focused { MASTERY_BPS_FOCUS_SLOT } else { 0 };
    let mastery_boost_bps = u16::from(dedication_level)
        .saturating_mul(MASTERY_BPS_PER_DEDICATION_LEVEL)
        .saturating_add(affinity_mastery_bps)
        .saturating_add(focus_mastery_bps)
        .saturating_add(synergy_mastery_bps)
        .min(MAX_MASTERY_BOOST_BPS);

    let affinity_forge_bps = match class_affinity_tier {
        0 => 0,
        1 => FORGE_DISCOUNT_BPS_TIER1_AFFINITY,
        t => FORGE_DISCOUNT_BPS_TIER1_AFFINITY.saturating_add(
            u16::from((t - 1).min(MAX_AFFINITY_TIER_STEPS_ABOVE_T1))
                .saturating_mul(FORGE_DISCOUNT_BPS_TIER2_STEP),
        ),
    };
    let focus_forge_bps = if focused {
        FORGE_DISCOUNT_BPS_FOCUS_SLOT
    } else {
        0
    };
    let forge_discount_bps = u16::from(dedication_level)
        .saturating_mul(FORGE_DISCOUNT_BPS_PER_DEDICATION_LEVEL)
        .saturating_add(affinity_forge_bps)
        .saturating_add(focus_forge_bps)
        .saturating_add(synergy_forge_bps)
        .min(MAX_FORGE_DISCOUNT_BPS);

    // Craft band bonus requires at least Lv 1 dedication; class affinity
    // accelerates reaching bands +1/+2 while off-spec Lv 9–10 reaches the same
    // +2 ceiling.
    let affinity_effective_levels: u8 = if dedication_level == 0 {
        0
    } else {
        match class_affinity_tier {
            0 => 0,
            1 => 1,
            _ => 2,
        }
    };
    let effective_level = dedication_level.saturating_add(affinity_effective_levels);
    let base_band_bonus: u8 = if effective_level >= 9 {
        2
    } else if effective_level >= 5 {
        1
    } else {
        0
    };
    let craft_band_bonus = base_band_bonus
        .saturating_add(synergy_band_bonus)
        .min(MAX_CRAFT_BAND_BONUS);

    DisciplineModifiers {
        discipline,
        dedication_level,
        class_affinity_tier,
        focused,
        mastery_boost_bps,
        forge_discount_bps,
        craft_band_bonus,
    }
}

/// Apply a basis-point discount (`0..=BPS_DENOMINATOR`) to an integer cost
/// without floating-point arithmetic or overflow.
pub const fn apply_bps_discount(base_cost: u16, discount_bps: u16) -> u16 {
    let clamped = if discount_bps > BPS_DENOMINATOR {
        BPS_DENOMINATOR
    } else {
        discount_bps
    };
    let keep_bps = (BPS_DENOMINATOR - clamped) as u32;
    ((base_cost as u32 * keep_bps) / BPS_DENOMINATOR as u32) as u16
}

/// Apply a basis-point boost (`base_value * (10_000 + boost_bps) / 10_000`)
/// with pure integer saturating arithmetic.
pub const fn apply_bps_boost(base_value: u32, boost_bps: u16) -> u32 {
    let scale = BPS_DENOMINATOR as u64 + boost_bps as u64;
    let boosted = (base_value as u64 * scale) / BPS_DENOMINATOR as u64;
    if boosted > u32::MAX as u64 {
        u32::MAX
    } else {
        boosted as u32
    }
}

/// Combined per-character specialization state suitable for embedding in actor
/// checkpoints and wire snapshots.
///
/// Human-readable JSON omits default fields (`{}` when empty so legacy saves
/// remain compact and byte-compatible). Positional binary formats always
/// serialize both fields in fixed declaration order.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterSpecialization {
    #[serde(default)]
    pub class_progress: ClassProgress,
    #[serde(default)]
    pub focus: FocusLoadout,
}

impl Serialize for CharacterSpecialization {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let include_class = !s.is_human_readable() || !self.class_progress.is_empty();
        let include_focus = !s.is_human_readable() || !self.focus.is_empty();
        let fields = usize::from(include_class) + usize::from(include_focus);
        let mut st = s.serialize_struct("CharacterSpecialization", fields)?;
        if include_class {
            st.serialize_field("class_progress", &self.class_progress)?;
        }
        if include_focus {
            st.serialize_field("focus", &self.focus)?;
        }
        st.end()
    }
}

impl CharacterSpecialization {
    pub fn is_default(&self) -> bool {
        self.class_progress.is_empty() && self.focus.is_empty()
    }

    pub fn active_synergies(
        &self,
        disciplines: &Disciplines,
        registry: &RulesRegistry,
    ) -> Vec<ActiveSynergy> {
        evaluate_synergies(disciplines, &self.focus, registry)
    }

    pub fn modifiers_for(
        &self,
        discipline: DisciplineId,
        disciplines: &Disciplines,
        registry: &RulesRegistry,
    ) -> DisciplineModifiers {
        compute_discipline_modifiers(
            discipline,
            disciplines,
            &self.class_progress,
            &self.focus,
            registry,
        )
    }

    pub fn valid(&self, disciplines: &Disciplines) -> bool {
        self.valid_with_rules(disciplines, RulesRegistry::builtin())
    }

    pub fn valid_with_rules(&self, disciplines: &Disciplines, registry: &RulesRegistry) -> bool {
        disciplines.valid_for(registry)
            && self.class_progress.valid_with_rules(disciplines, registry)
            && self.focus.valid_with_rules(registry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CLASS_ARTISAN, CLASS_BLADESMITH, CLASS_VANGUARD, DISCIPLINE_HAIRSTYLING, DisciplineDef,
        DisciplineRequirement, MVP_DISCIPLINES, PRIMITIVE_ALCHEMIC_DISTILL,
        PRIMITIVE_FORAGE_HARVEST, PRIMITIVE_FORGE_TEMPER, PRIMITIVE_GUARD_STANCE,
        PRIMITIVE_HAIR_STYLE, PRIMITIVE_HEAVY_STRIKE, PRIMITIVE_LIGHT_STRIKE,
    };
    use proptest::prelude::*;

    /// Strict positional binary serde test codec (`is_human_readable() == false`)
    /// matching `postcard`'s positional struct encoding (no field names, no
    /// omitted default fields). Any accidental field omission in binary mode
    /// fails deserialization immediately.
    mod positional_binary {
        use serde::de::{self, DeserializeSeed, SeqAccess, VariantAccess, Visitor};
        use serde::ser::{
            self, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant,
            SerializeTuple, SerializeTupleStruct, SerializeTupleVariant,
        };
        use serde::{Deserialize, Serialize};
        use std::fmt;

        #[derive(Debug, PartialEq, Eq)]
        pub struct CodecError(String);

        impl fmt::Display for CodecError {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
        impl std::error::Error for CodecError {}
        impl ser::Error for CodecError {
            fn custom<T: fmt::Display>(msg: T) -> Self {
                Self(msg.to_string())
            }
        }
        impl de::Error for CodecError {
            fn custom<T: fmt::Display>(msg: T) -> Self {
                Self(msg.to_string())
            }
        }

        pub fn to_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>, CodecError> {
            let mut ser = BinSer { out: Vec::new() };
            value.serialize(&mut ser)?;
            Ok(ser.out)
        }

        pub fn from_bytes<'de, T: Deserialize<'de>>(bytes: &'de [u8]) -> Result<T, CodecError> {
            let mut de = BinDe { bytes, pos: 0 };
            let val = T::deserialize(&mut de)?;
            if de.pos != de.bytes.len() {
                return Err(CodecError(format!(
                    "trailing bytes: consumed {} of {}",
                    de.pos,
                    de.bytes.len()
                )));
            }
            Ok(val)
        }

        struct BinSer {
            out: Vec<u8>,
        }

        impl ser::Serializer for &mut BinSer {
            type Ok = ();
            type Error = CodecError;
            type SerializeSeq = Self;
            type SerializeTuple = Self;
            type SerializeTupleStruct = Self;
            type SerializeTupleVariant = Self;
            type SerializeMap = Self;
            type SerializeStruct = Self;
            type SerializeStructVariant = Self;

            fn is_human_readable(&self) -> bool {
                false
            }
            fn serialize_bool(self, v: bool) -> Result<(), CodecError> {
                self.out.push(u8::from(v));
                Ok(())
            }
            fn serialize_i8(self, v: i8) -> Result<(), CodecError> {
                self.out.push(v as u8);
                Ok(())
            }
            fn serialize_i16(self, v: i16) -> Result<(), CodecError> {
                self.out.extend_from_slice(&v.to_le_bytes());
                Ok(())
            }
            fn serialize_i32(self, v: i32) -> Result<(), CodecError> {
                self.out.extend_from_slice(&v.to_le_bytes());
                Ok(())
            }
            fn serialize_i64(self, v: i64) -> Result<(), CodecError> {
                self.out.extend_from_slice(&v.to_le_bytes());
                Ok(())
            }
            fn serialize_u8(self, v: u8) -> Result<(), CodecError> {
                self.out.push(v);
                Ok(())
            }
            fn serialize_u16(self, v: u16) -> Result<(), CodecError> {
                self.out.extend_from_slice(&v.to_le_bytes());
                Ok(())
            }
            fn serialize_u32(self, v: u32) -> Result<(), CodecError> {
                self.out.extend_from_slice(&v.to_le_bytes());
                Ok(())
            }
            fn serialize_u64(self, v: u64) -> Result<(), CodecError> {
                self.out.extend_from_slice(&v.to_le_bytes());
                Ok(())
            }
            fn serialize_f32(self, _v: f32) -> Result<(), CodecError> {
                Err(CodecError("floats forbidden".into()))
            }
            fn serialize_f64(self, _v: f64) -> Result<(), CodecError> {
                Err(CodecError("floats forbidden".into()))
            }
            fn serialize_char(self, v: char) -> Result<(), CodecError> {
                self.serialize_u32(v as u32)
            }
            fn serialize_str(self, v: &str) -> Result<(), CodecError> {
                self.serialize_bytes(v.as_bytes())
            }
            fn serialize_bytes(self, v: &[u8]) -> Result<(), CodecError> {
                self.serialize_u32(v.len() as u32)?;
                self.out.extend_from_slice(v);
                Ok(())
            }
            fn serialize_none(self) -> Result<(), CodecError> {
                self.out.push(0);
                Ok(())
            }
            fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<(), CodecError> {
                self.out.push(1);
                value.serialize(self)
            }
            fn serialize_unit(self) -> Result<(), CodecError> {
                Ok(())
            }
            fn serialize_unit_struct(self, _name: &'static str) -> Result<(), CodecError> {
                Ok(())
            }
            fn serialize_unit_variant(
                self,
                _name: &'static str,
                variant_index: u32,
                _variant: &'static str,
            ) -> Result<(), CodecError> {
                self.serialize_u32(variant_index)
            }
            fn serialize_newtype_struct<T: ?Sized + Serialize>(
                self,
                _name: &'static str,
                value: &T,
            ) -> Result<(), CodecError> {
                value.serialize(self)
            }
            fn serialize_newtype_variant<T: ?Sized + Serialize>(
                self,
                _name: &'static str,
                variant_index: u32,
                _variant: &'static str,
                value: &T,
            ) -> Result<(), CodecError> {
                self.serialize_u32(variant_index)?;
                value.serialize(self)
            }
            fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq, CodecError> {
                let len = len.ok_or_else(|| CodecError("sequence length required".into()))?;
                self.serialize_u32(len as u32)?;
                Ok(self)
            }
            fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple, CodecError> {
                Ok(self)
            }
            fn serialize_tuple_struct(
                self,
                _name: &'static str,
                _len: usize,
            ) -> Result<Self::SerializeTupleStruct, CodecError> {
                Ok(self)
            }
            fn serialize_tuple_variant(
                self,
                _name: &'static str,
                variant_index: u32,
                _variant: &'static str,
                _len: usize,
            ) -> Result<Self::SerializeTupleVariant, CodecError> {
                self.serialize_u32(variant_index)?;
                Ok(self)
            }
            fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap, CodecError> {
                let len = len.ok_or_else(|| CodecError("map length required".into()))?;
                self.serialize_u32(len as u32)?;
                Ok(self)
            }
            fn serialize_struct(
                self,
                _name: &'static str,
                _len: usize,
            ) -> Result<Self::SerializeStruct, CodecError> {
                Ok(self)
            }
            fn serialize_struct_variant(
                self,
                _name: &'static str,
                variant_index: u32,
                _variant: &'static str,
                _len: usize,
            ) -> Result<Self::SerializeStructVariant, CodecError> {
                self.serialize_u32(variant_index)?;
                Ok(self)
            }
        }

        impl SerializeSeq for &mut BinSer {
            type Ok = ();
            type Error = CodecError;
            fn serialize_element<T: ?Sized + Serialize>(
                &mut self,
                v: &T,
            ) -> Result<(), CodecError> {
                v.serialize(&mut **self)
            }
            fn end(self) -> Result<(), CodecError> {
                Ok(())
            }
        }
        impl SerializeTuple for &mut BinSer {
            type Ok = ();
            type Error = CodecError;
            fn serialize_element<T: ?Sized + Serialize>(
                &mut self,
                v: &T,
            ) -> Result<(), CodecError> {
                v.serialize(&mut **self)
            }
            fn end(self) -> Result<(), CodecError> {
                Ok(())
            }
        }
        impl SerializeTupleStruct for &mut BinSer {
            type Ok = ();
            type Error = CodecError;
            fn serialize_field<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), CodecError> {
                v.serialize(&mut **self)
            }
            fn end(self) -> Result<(), CodecError> {
                Ok(())
            }
        }
        impl SerializeTupleVariant for &mut BinSer {
            type Ok = ();
            type Error = CodecError;
            fn serialize_field<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), CodecError> {
                v.serialize(&mut **self)
            }
            fn end(self) -> Result<(), CodecError> {
                Ok(())
            }
        }
        impl SerializeMap for &mut BinSer {
            type Ok = ();
            type Error = CodecError;
            fn serialize_key<T: ?Sized + Serialize>(&mut self, k: &T) -> Result<(), CodecError> {
                k.serialize(&mut **self)
            }
            fn serialize_value<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), CodecError> {
                v.serialize(&mut **self)
            }
            fn end(self) -> Result<(), CodecError> {
                Ok(())
            }
        }
        impl SerializeStruct for &mut BinSer {
            type Ok = ();
            type Error = CodecError;
            fn serialize_field<T: ?Sized + Serialize>(
                &mut self,
                _key: &'static str,
                v: &T,
            ) -> Result<(), CodecError> {
                v.serialize(&mut **self)
            }
            fn end(self) -> Result<(), CodecError> {
                Ok(())
            }
        }
        impl SerializeStructVariant for &mut BinSer {
            type Ok = ();
            type Error = CodecError;
            fn serialize_field<T: ?Sized + Serialize>(
                &mut self,
                _key: &'static str,
                v: &T,
            ) -> Result<(), CodecError> {
                v.serialize(&mut **self)
            }
            fn end(self) -> Result<(), CodecError> {
                Ok(())
            }
        }

        struct BinDe<'de> {
            bytes: &'de [u8],
            pos: usize,
        }

        impl<'de> BinDe<'de> {
            fn take(&mut self, n: usize) -> Result<&'de [u8], CodecError> {
                let end = self
                    .pos
                    .checked_add(n)
                    .ok_or_else(|| CodecError("offset overflow".into()))?;
                if end > self.bytes.len() {
                    return Err(CodecError("unexpected EOF".into()));
                }
                let slice = &self.bytes[self.pos..end];
                self.pos = end;
                Ok(slice)
            }
            fn read_u8(&mut self) -> Result<u8, CodecError> {
                Ok(self.take(1)?[0])
            }
            fn read_u16(&mut self) -> Result<u16, CodecError> {
                let mut buf = [0u8; 2];
                buf.copy_from_slice(self.take(2)?);
                Ok(u16::from_le_bytes(buf))
            }
            fn read_u32(&mut self) -> Result<u32, CodecError> {
                let mut buf = [0u8; 4];
                buf.copy_from_slice(self.take(4)?);
                Ok(u32::from_le_bytes(buf))
            }
            fn read_u64(&mut self) -> Result<u64, CodecError> {
                let mut buf = [0u8; 8];
                buf.copy_from_slice(self.take(8)?);
                Ok(u64::from_le_bytes(buf))
            }
        }

        struct FixedSeq<'a, 'de> {
            de: &'a mut BinDe<'de>,
            remaining: usize,
        }

        impl<'a, 'de> SeqAccess<'de> for FixedSeq<'a, 'de> {
            type Error = CodecError;
            fn next_element_seed<T: DeserializeSeed<'de>>(
                &mut self,
                seed: T,
            ) -> Result<Option<T::Value>, CodecError> {
                if self.remaining == 0 {
                    return Ok(None);
                }
                self.remaining -= 1;
                seed.deserialize(&mut *self.de).map(Some)
            }
        }

        struct EnumDe<'a, 'de> {
            de: &'a mut BinDe<'de>,
        }

        impl<'a, 'de> de::EnumAccess<'de> for EnumDe<'a, 'de> {
            type Error = CodecError;
            type Variant = Self;
            fn variant_seed<V: DeserializeSeed<'de>>(
                self,
                seed: V,
            ) -> Result<(V::Value, Self::Variant), CodecError> {
                let idx = self.de.read_u32()?;
                let val = seed.deserialize(de::value::U32Deserializer::<CodecError>::new(idx))?;
                Ok((val, self))
            }
        }

        impl<'a, 'de> VariantAccess<'de> for EnumDe<'a, 'de> {
            type Error = CodecError;
            fn unit_variant(self) -> Result<(), CodecError> {
                Ok(())
            }
            fn newtype_variant_seed<T: DeserializeSeed<'de>>(
                self,
                seed: T,
            ) -> Result<T::Value, CodecError> {
                seed.deserialize(self.de)
            }
            fn tuple_variant<V: Visitor<'de>>(
                self,
                len: usize,
                visitor: V,
            ) -> Result<V::Value, CodecError> {
                visitor.visit_seq(FixedSeq {
                    de: self.de,
                    remaining: len,
                })
            }
            fn struct_variant<V: Visitor<'de>>(
                self,
                fields: &'static [&'static str],
                visitor: V,
            ) -> Result<V::Value, CodecError> {
                visitor.visit_seq(FixedSeq {
                    de: self.de,
                    remaining: fields.len(),
                })
            }
        }

        impl<'de> de::Deserializer<'de> for &mut BinDe<'de> {
            type Error = CodecError;

            fn is_human_readable(&self) -> bool {
                false
            }
            fn deserialize_any<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, CodecError> {
                Err(CodecError("positional binary does not support any".into()))
            }
            fn deserialize_bool<V: Visitor<'de>>(self, v: V) -> Result<V::Value, CodecError> {
                match self.read_u8()? {
                    0 => v.visit_bool(false),
                    1 => v.visit_bool(true),
                    _ => Err(CodecError("invalid bool tag".into())),
                }
            }
            fn deserialize_i8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, CodecError> {
                v.visit_i8(self.read_u8()? as i8)
            }
            fn deserialize_i16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, CodecError> {
                v.visit_i16(self.read_u16()? as i16)
            }
            fn deserialize_i32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, CodecError> {
                v.visit_i32(self.read_u32()? as i32)
            }
            fn deserialize_i64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, CodecError> {
                v.visit_i64(self.read_u64()? as i64)
            }
            fn deserialize_u8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, CodecError> {
                v.visit_u8(self.read_u8()?)
            }
            fn deserialize_u16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, CodecError> {
                v.visit_u16(self.read_u16()?)
            }
            fn deserialize_u32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, CodecError> {
                v.visit_u32(self.read_u32()?)
            }
            fn deserialize_u64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, CodecError> {
                v.visit_u64(self.read_u64()?)
            }
            fn deserialize_f32<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, CodecError> {
                Err(CodecError("floats forbidden".into()))
            }
            fn deserialize_f64<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, CodecError> {
                Err(CodecError("floats forbidden".into()))
            }
            fn deserialize_char<V: Visitor<'de>>(self, v: V) -> Result<V::Value, CodecError> {
                let c = char::from_u32(self.read_u32()?)
                    .ok_or_else(|| CodecError("invalid char".into()))?;
                v.visit_char(c)
            }
            fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value, CodecError> {
                let len = self.read_u32()? as usize;
                let s = std::str::from_utf8(self.take(len)?)
                    .map_err(|_| CodecError("invalid utf8".into()))?;
                v.visit_borrowed_str(s)
            }
            fn deserialize_string<V: Visitor<'de>>(self, v: V) -> Result<V::Value, CodecError> {
                self.deserialize_str(v)
            }
            fn deserialize_bytes<V: Visitor<'de>>(self, v: V) -> Result<V::Value, CodecError> {
                let len = self.read_u32()? as usize;
                v.visit_borrowed_bytes(self.take(len)?)
            }
            fn deserialize_byte_buf<V: Visitor<'de>>(self, v: V) -> Result<V::Value, CodecError> {
                self.deserialize_bytes(v)
            }
            fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, CodecError> {
                match self.read_u8()? {
                    0 => v.visit_none(),
                    1 => v.visit_some(self),
                    _ => Err(CodecError("invalid option tag".into())),
                }
            }
            fn deserialize_unit<V: Visitor<'de>>(self, v: V) -> Result<V::Value, CodecError> {
                v.visit_unit()
            }
            fn deserialize_unit_struct<V: Visitor<'de>>(
                self,
                _name: &'static str,
                v: V,
            ) -> Result<V::Value, CodecError> {
                v.visit_unit()
            }
            fn deserialize_newtype_struct<V: Visitor<'de>>(
                self,
                _name: &'static str,
                v: V,
            ) -> Result<V::Value, CodecError> {
                v.visit_newtype_struct(self)
            }
            fn deserialize_seq<V: Visitor<'de>>(self, v: V) -> Result<V::Value, CodecError> {
                let len = self.read_u32()? as usize;
                v.visit_seq(FixedSeq {
                    de: self,
                    remaining: len,
                })
            }
            fn deserialize_tuple<V: Visitor<'de>>(
                self,
                len: usize,
                v: V,
            ) -> Result<V::Value, CodecError> {
                v.visit_seq(FixedSeq {
                    de: self,
                    remaining: len,
                })
            }
            fn deserialize_tuple_struct<V: Visitor<'de>>(
                self,
                _name: &'static str,
                len: usize,
                v: V,
            ) -> Result<V::Value, CodecError> {
                v.visit_seq(FixedSeq {
                    de: self,
                    remaining: len,
                })
            }
            fn deserialize_map<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, CodecError> {
                Err(CodecError(
                    "maps unsupported in positional test codec".into(),
                ))
            }
            fn deserialize_struct<V: Visitor<'de>>(
                self,
                _name: &'static str,
                fields: &'static [&'static str],
                v: V,
            ) -> Result<V::Value, CodecError> {
                v.visit_seq(FixedSeq {
                    de: self,
                    remaining: fields.len(),
                })
            }
            fn deserialize_enum<V: Visitor<'de>>(
                self,
                _name: &'static str,
                _variants: &'static [&'static str],
                v: V,
            ) -> Result<V::Value, CodecError> {
                v.visit_enum(EnumDe { de: self })
            }
            fn deserialize_identifier<V: Visitor<'de>>(
                self,
                _v: V,
            ) -> Result<V::Value, CodecError> {
                Err(CodecError(
                    "identifiers unsupported in positional codec".into(),
                ))
            }
            fn deserialize_ignored_any<V: Visitor<'de>>(
                self,
                _v: V,
            ) -> Result<V::Value, CodecError> {
                Err(CodecError("ignored_any unsupported".into()))
            }
        }
    }

    /// Build a production-valid custom rules registry extending Gate 0B MVP with
    /// a 10-level Smithing curve, a full Tier 1..=10 advancement chain, and a
    /// second Tier-2 sibling branch. Verified via `RulesRegistry::validate()`
    /// and `validate_specialization_registry()`.
    fn extended_ten_tier_registry() -> RulesRegistry {
        let mut reg = RulesRegistry::mvp();
        let smithing = reg.disciplines.get_mut(&DISCIPLINE_SMITHING).unwrap();
        smithing.max_level = MAX_DEDICATION_LEVEL;
        smithing.level_xp = DEDICATION_LEVEL_XP.to_vec();

        let mut parent = CLASS_BLADESMITH;
        for tier in 3u8..=MAX_SPECIALIZATION_CLASS_TIER {
            let id = ClassId(100 + u16::from(tier));
            reg.classes.insert(
                id,
                ClassDef {
                    id,
                    slug: format!("bladesmith_t{tier}"),
                    tier,
                    parent_class: Some(parent),
                    requirements: vec![DisciplineRequirement {
                        discipline: DISCIPLINE_SMITHING,
                        min_level: tier,
                    }],
                    unlocked_primitives: vec![PRIMITIVE_FORGE_TEMPER],
                },
            );
            parent = id;
        }
        // Sibling Tier-2 branch off CLASS_ARTISAN to test sideways lock rejection.
        let alchemist_t2 = ClassId(202);
        reg.classes.insert(
            alchemist_t2,
            ClassDef {
                id: alchemist_t2,
                slug: "grand_alchemist".into(),
                tier: 2,
                parent_class: Some(CLASS_ARTISAN),
                requirements: vec![DisciplineRequirement {
                    discipline: DISCIPLINE_ALCHEMY,
                    min_level: 2,
                }],
                unlocked_primitives: vec![PRIMITIVE_ALCHEMIC_DISTILL],
            },
        );
        assert_eq!(reg.validate(), Ok(()));
        assert_eq!(validate_specialization_registry(&reg), Ok(()));
        reg
    }

    #[test]
    fn dedication_curve_lv1_to_lv10_matches_mvp_prefix_and_saturates() {
        let reg = RulesRegistry::builtin();
        assert_eq!(dedication_level_for_xp(0), 0);
        assert_eq!(dedication_level_for_xp(1), 0);
        assert_eq!(dedication_xp_for_level(0), Some(0));
        assert_eq!(dedication_xp_for_level(11), None);
        assert_eq!(xp_to_next_dedication_level(0), Some(2));
        assert_eq!(xp_to_next_dedication_level(120), None);
        assert_eq!(xp_to_next_dedication_level(u32::MAX), None);

        for (idx, &threshold) in DEDICATION_LEVEL_XP.iter().enumerate() {
            let expected_level = (idx + 1) as u8;
            assert_eq!(dedication_level_for_xp(threshold - 1), expected_level - 1);
            assert_eq!(dedication_level_for_xp(threshold), expected_level);
            assert_eq!(dedication_xp_for_level(expected_level), Some(threshold));
            if expected_level <= 5 {
                let mvp_def = reg.discipline(DISCIPLINE_SMITHING).unwrap();
                assert_eq!(mvp_def.level_for_xp(threshold), expected_level);
            }
        }

        let mut d = Disciplines::default();
        assert_eq!(
            award_discipline_xp(&mut d, DisciplineId(0), 5, reg),
            Err(SpecializationError::UnknownDiscipline(DisciplineId(0)))
        );
        assert_eq!(
            award_discipline_xp(&mut d, DisciplineId(999), 5, reg),
            Err(SpecializationError::UnknownDiscipline(DisciplineId(999)))
        );
        assert_eq!(
            award_discipline_xp(&mut d, DISCIPLINE_SMITHING, 0, reg),
            Err(SpecializationError::ZeroXpAmount)
        );
        assert!(d.is_empty());

        let a1 = award_discipline_xp(&mut d, DISCIPLINE_SMITHING, 20, reg).unwrap();
        assert_eq!(a1.previous_level, 0);
        assert_eq!(a1.new_level, 5);
        assert_eq!(a1.levels_gained(), 5);

        let a2 = award_discipline_xp(&mut d, DISCIPLINE_SMITHING, 100, reg).unwrap();
        assert_eq!(a2.previous_xp, 20);
        assert_eq!(a2.new_xp, 120);
        assert_eq!(a2.previous_level, 5);
        assert_eq!(a2.new_level, MAX_DEDICATION_LEVEL);

        let sat = award_discipline_xp(&mut d, DISCIPLINE_SMITHING, u32::MAX, reg).unwrap();
        assert_eq!(sat.new_xp, u32::MAX);
        assert_eq!(sat.new_level, MAX_DEDICATION_LEVEL);
    }

    #[test]
    fn tier1_switching_is_free_unlocked_and_never_resets_cooldowns_or_duplicates_grants() {
        let reg = RulesRegistry::builtin();
        let d = Disciplines::default();
        let mut progress = ClassProgress::default();

        // Combat and craft locks block switching.
        assert_eq!(
            progress.switch_tier1(CLASS_VANGUARD, &d, ActivityLock::Combat, reg),
            Err(SpecializationError::ActivityLocked(ActivityLock::Combat))
        );
        assert_eq!(
            progress.switch_tier1(CLASS_VANGUARD, &d, ActivityLock::Craft, reg),
            Err(SpecializationError::ActivityLocked(ActivityLock::Craft))
        );
        assert!(progress.is_empty());

        // Pick Vanguard first.
        let t1 = progress
            .switch_tier1(CLASS_VANGUARD, &d, ActivityLock::None, reg)
            .unwrap();
        assert_eq!(t1.previous_class, None);
        assert_eq!(t1.active_class, CLASS_VANGUARD);
        assert_eq!(t1.tier, 1);
        assert!(!t1.permanent);
        assert!(t1.changed);
        assert!(!t1.resets_cooldowns);
        assert_eq!(
            t1.newly_granted_primitives,
            vec![
                PRIMITIVE_LIGHT_STRIKE,
                PRIMITIVE_GUARD_STANCE,
                PRIMITIVE_FORAGE_HARVEST
            ]
        );

        // Switch to Artisan: FORAGE_HARVEST was already granted and is NOT duplicated.
        let t2 = progress
            .switch_tier1(CLASS_ARTISAN, &d, ActivityLock::None, reg)
            .unwrap();
        assert_eq!(t2.previous_class, Some(CLASS_VANGUARD));
        assert_eq!(t2.active_class, CLASS_ARTISAN);
        assert!(!t2.resets_cooldowns);
        assert_eq!(
            t2.newly_granted_primitives,
            vec![
                PRIMITIVE_FORGE_TEMPER,
                PRIMITIVE_ALCHEMIC_DISTILL,
                PRIMITIVE_HAIR_STYLE
            ]
        );

        // Switch back to Vanguard: zero duplicate grants, no cooldown reset.
        let t3 = progress
            .switch_tier1(CLASS_VANGUARD, &d, ActivityLock::None, reg)
            .unwrap();
        assert!(t3.changed);
        assert!(!t3.resets_cooldowns);
        assert!(t3.newly_granted_primitives.is_empty());

        // Re-selecting same active Tier-1 class is an idempotent no-op.
        let t4 = progress
            .switch_tier1(CLASS_VANGUARD, &d, ActivityLock::None, reg)
            .unwrap();
        assert!(!t4.changed);
        assert!(!t4.resets_cooldowns);
        assert!(t4.newly_granted_primitives.is_empty());
        assert!(progress.valid(&d));
    }

    #[test]
    fn tier2_to_tier10_permanent_advancement_enforces_prerequisites_confirm_and_lock() {
        let reg = extended_ten_tier_registry();
        let reg_json = reg.to_json().unwrap();
        assert_eq!(RulesRegistry::from_json(&reg_json).unwrap(), reg);
        let mut d = Disciplines::default();
        let mut progress = ClassProgress::default();

        // Unknown class rejected.
        assert_eq!(
            progress.advance_class(ClassId(999), &d, ActivityLock::None, true, &reg),
            Err(SpecializationError::UnknownClass(ClassId(999)))
        );

        // Missing parent class before selecting Artisan.
        assert_eq!(
            progress.advance_class(CLASS_BLADESMITH, &d, ActivityLock::None, true, &reg),
            Err(SpecializationError::MissingParentClass {
                required: CLASS_ARTISAN,
                current: None
            })
        );

        progress
            .switch_tier1(CLASS_VANGUARD, &d, ActivityLock::None, &reg)
            .unwrap();
        assert_eq!(
            progress.advance_class(CLASS_BLADESMITH, &d, ActivityLock::None, true, &reg),
            Err(SpecializationError::MissingParentClass {
                required: CLASS_ARTISAN,
                current: Some(CLASS_VANGUARD)
            })
        );

        // Switch to Artisan, check discipline prerequisites (Smithing Lv 2, Combat Lv 1).
        progress
            .switch_tier1(CLASS_ARTISAN, &d, ActivityLock::None, &reg)
            .unwrap();
        assert_eq!(
            progress.advance_class(CLASS_BLADESMITH, &d, ActivityLock::None, true, &reg),
            Err(SpecializationError::InsufficientDisciplineLevel {
                discipline: DISCIPLINE_SMITHING,
                required: 2,
                current: 0
            })
        );

        award_discipline_xp(&mut d, DISCIPLINE_SMITHING, 5, &reg).unwrap();
        assert_eq!(
            progress.advance_class(CLASS_BLADESMITH, &d, ActivityLock::None, true, &reg),
            Err(SpecializationError::InsufficientDisciplineLevel {
                discipline: DISCIPLINE_COMBAT,
                required: 1,
                current: 0
            })
        );

        award_discipline_xp(&mut d, DISCIPLINE_COMBAT, 2, &reg).unwrap();

        // Two-step confirmation required: confirm=false returns ConfirmationRequired without mutating.
        let preview = progress
            .preview_transition(CLASS_BLADESMITH, &d, ActivityLock::None, &reg)
            .unwrap();
        assert!(preview.requires_confirmation && preview.permanent);
        assert_eq!(
            preview.newly_granted_primitives,
            vec![PRIMITIVE_HEAVY_STRIKE]
        );

        assert_eq!(
            progress.advance_class(CLASS_BLADESMITH, &d, ActivityLock::None, false, &reg),
            Err(SpecializationError::ConfirmationRequired)
        );
        assert_eq!(progress.active_class(), Some(CLASS_ARTISAN));
        assert!(progress.permanent_lineage().is_empty());

        // Locked activity blocks even with confirm=true.
        assert_eq!(
            progress.advance_class(
                CLASS_BLADESMITH,
                &d,
                ActivityLock::CombatAndCraft,
                true,
                &reg
            ),
            Err(SpecializationError::ActivityLocked(
                ActivityLock::CombatAndCraft
            ))
        );

        // Confirm permanent advancement to Tier 2 Bladesmith.
        let adv = progress
            .advance_class(CLASS_BLADESMITH, &d, ActivityLock::None, true, &reg)
            .unwrap();
        assert!(adv.permanent && adv.changed && !adv.resets_cooldowns);
        assert_eq!(adv.tier, 2);
        assert_eq!(adv.newly_granted_primitives, vec![PRIMITIVE_HEAVY_STRIKE]);
        assert_eq!(
            progress.permanent_lineage(),
            &[CLASS_ARTISAN, CLASS_BLADESMITH]
        );
        assert!(progress.valid_with_rules(&d, &reg));

        // Cannot switch back to Tier 1 or sideways to another Tier 2 class.
        assert_eq!(
            progress.switch_tier1(CLASS_VANGUARD, &d, ActivityLock::None, &reg),
            Err(SpecializationError::AlreadyAtTier2Plus)
        );
        assert_eq!(
            progress.advance_class(CLASS_BLADESMITH, &d, ActivityLock::None, true, &reg),
            Err(SpecializationError::AlreadyAtTier2Plus)
        );
        award_discipline_xp(&mut d, DISCIPLINE_ALCHEMY, 5, &reg).unwrap();
        assert_eq!(
            progress.advance_class(ClassId(202), &d, ActivityLock::None, true, &reg),
            Err(SpecializationError::AlreadyAtTier2Plus)
        );

        // Advance cleanly through Tiers 3..=5 at Smithing Lv 5 (20 XP total),
        // then verify Tier 6 is gated until Lv 6+ before advancing through Tier 10.
        award_discipline_xp(&mut d, DISCIPLINE_SMITHING, 15, &reg).unwrap(); // 20 XP -> Lv 5
        for tier in 3u8..=5u8 {
            let next_id = ClassId(100 + u16::from(tier));
            assert_eq!(
                progress.advance_class(next_id, &d, ActivityLock::None, false, &reg),
                Err(SpecializationError::ConfirmationRequired)
            );
            let step = progress
                .advance_class(next_id, &d, ActivityLock::None, true, &reg)
                .unwrap();
            assert_eq!(step.tier, tier);
            assert!(step.permanent);
            assert!(step.newly_granted_primitives.is_empty());
            assert!(progress.valid_with_rules(&d, &reg));
        }
        assert_eq!(
            progress.advance_class(ClassId(106), &d, ActivityLock::None, true, &reg),
            Err(SpecializationError::InsufficientDisciplineLevel {
                discipline: DISCIPLINE_SMITHING,
                required: 6,
                current: 5,
            })
        );

        award_discipline_xp(&mut d, DISCIPLINE_SMITHING, 100, &reg).unwrap(); // 120 XP -> Lv 10
        for tier in 6u8..=MAX_SPECIALIZATION_CLASS_TIER {
            let next_id = ClassId(100 + u16::from(tier));
            assert_eq!(
                progress.advance_class(next_id, &d, ActivityLock::None, false, &reg),
                Err(SpecializationError::ConfirmationRequired)
            );
            let step = progress
                .advance_class(next_id, &d, ActivityLock::None, true, &reg)
                .unwrap();
            assert_eq!(step.tier, tier);
            assert!(step.permanent);
            assert!(step.newly_granted_primitives.is_empty());
            assert!(progress.valid_with_rules(&d, &reg));
        }
        assert_eq!(progress.active_tier(&reg), MAX_SPECIALIZATION_CLASS_TIER);
        assert_eq!(
            progress.permanent_lineage().len(),
            usize::from(MAX_SPECIALIZATION_CLASS_TIER)
        );
    }

    #[test]
    fn dedication_gated_off_spec_parity_matches_specialist_ceiling() {
        let reg = RulesRegistry::builtin();

        // Off-spec Vanguard with empty focus vs specialized Bladesmith with focus + synergies.
        let mut off_spec_d = Disciplines::default();
        let mut off_spec_class = ClassProgress::default();
        off_spec_class
            .switch_tier1(CLASS_VANGUARD, &off_spec_d, ActivityLock::None, reg)
            .unwrap();
        let empty_focus = FocusLoadout::new();

        let mut spec_d = Disciplines::default();
        award_discipline_xp(&mut spec_d, DISCIPLINE_SMITHING, 5, reg).unwrap();
        award_discipline_xp(&mut spec_d, DISCIPLINE_COMBAT, 2, reg).unwrap();
        award_discipline_xp(&mut spec_d, DISCIPLINE_ALCHEMY, 5, reg).unwrap();
        let mut spec_class = ClassProgress::default();
        spec_class
            .switch_tier1(CLASS_ARTISAN, &spec_d, ActivityLock::None, reg)
            .unwrap();
        spec_class
            .advance_class(CLASS_BLADESMITH, &spec_d, ActivityLock::None, true, reg)
            .unwrap();
        let mut spec_focus = FocusLoadout::new();
        spec_focus
            .set_all(
                [
                    Some(DISCIPLINE_SMITHING),
                    Some(DISCIPLINE_ALCHEMY),
                    Some(DISCIPLINE_COMBAT),
                ],
                ActivityLock::None,
                reg,
            )
            .unwrap();

        // Early level (Lv 2): specialist enjoys an acceleration advantage.
        award_discipline_xp(&mut off_spec_d, DISCIPLINE_SMITHING, 5, reg).unwrap();
        let early_off = compute_discipline_modifiers(
            DISCIPLINE_SMITHING,
            &off_spec_d,
            &off_spec_class,
            &empty_focus,
            reg,
        );
        let early_spec = compute_discipline_modifiers(
            DISCIPLINE_SMITHING,
            &spec_d,
            &spec_class,
            &spec_focus,
            reg,
        );
        assert!(early_spec.mastery_boost_bps > early_off.mastery_boost_bps);
        assert!(early_spec.forge_discount_bps > early_off.forge_discount_bps);

        // Max dedication (Lv 10): off-spec reaches the EXACT same hard ceilings.
        award_discipline_xp(&mut off_spec_d, DISCIPLINE_SMITHING, 115, reg).unwrap();
        award_discipline_xp(&mut spec_d, DISCIPLINE_SMITHING, 115, reg).unwrap();
        let max_off = compute_discipline_modifiers(
            DISCIPLINE_SMITHING,
            &off_spec_d,
            &off_spec_class,
            &empty_focus,
            reg,
        );
        let max_spec = compute_discipline_modifiers(
            DISCIPLINE_SMITHING,
            &spec_d,
            &spec_class,
            &spec_focus,
            reg,
        );
        assert_eq!(max_off.mastery_boost_bps, MAX_MASTERY_BOOST_BPS);
        assert_eq!(max_off.forge_discount_bps, MAX_FORGE_DISCOUNT_BPS);
        assert_eq!(max_off.craft_band_bonus, MAX_CRAFT_BAND_BONUS);
        assert_eq!(max_off.mastery_boost_bps, max_spec.mastery_boost_bps);
        assert_eq!(max_off.forge_discount_bps, max_spec.forge_discount_bps);
        assert_eq!(max_off.craft_band_bonus, max_spec.craft_band_bonus);

        // Integer bps arithmetic helpers.
        assert_eq!(apply_bps_discount(100, 2_000), 80);
        assert_eq!(apply_bps_discount(100, u16::MAX), 0);
        assert_eq!(apply_bps_boost(1_000, 2_500), 1_250);
        assert_eq!(apply_bps_boost(u32::MAX, 2_500), u32::MAX);
    }

    #[test]
    fn focus_loadout_and_cross_discipline_synergies_including_data_only_hairstyling() {
        let reg = RulesRegistry::builtin();
        let mut focus = FocusLoadout::new();

        // Reject unknown, zero, out-of-range slot, duplicates, and locked respecs.
        assert_eq!(
            focus.set_slot(0, Some(DisciplineId(0)), ActivityLock::None, reg),
            Err(SpecializationError::UnknownDiscipline(DisciplineId(0)))
        );
        assert_eq!(
            focus.set_slot(0, Some(DisciplineId(777)), ActivityLock::None, reg),
            Err(SpecializationError::UnknownDiscipline(DisciplineId(777)))
        );
        assert_eq!(
            focus.set_slot(3, Some(DISCIPLINE_SMITHING), ActivityLock::None, reg),
            Err(SpecializationError::InvalidFocusSlot { slot: 3 })
        );
        assert_eq!(
            focus.set_slot(0, Some(DISCIPLINE_SMITHING), ActivityLock::Combat, reg),
            Err(SpecializationError::ActivityLocked(ActivityLock::Combat))
        );
        assert_eq!(
            focus.equip(DISCIPLINE_SMITHING, ActivityLock::Craft, reg),
            Err(SpecializationError::ActivityLocked(ActivityLock::Craft))
        );

        assert_eq!(
            focus.equip(DISCIPLINE_SMITHING, ActivityLock::None, reg),
            Ok(0)
        );
        assert_eq!(
            focus.equip(DISCIPLINE_SMITHING, ActivityLock::None, reg),
            Err(SpecializationError::DuplicateFocusDiscipline(
                DISCIPLINE_SMITHING
            ))
        );
        assert_eq!(
            focus.equip(DISCIPLINE_ALCHEMY, ActivityLock::None, reg),
            Ok(1)
        );
        assert_eq!(
            focus.equip(DISCIPLINE_COMBAT, ActivityLock::None, reg),
            Ok(2)
        );
        assert_eq!(
            focus.equip(DISCIPLINE_FORAGING, ActivityLock::None, reg),
            Err(SpecializationError::FocusLoadoutFull)
        );

        let mut d = Disciplines::default();
        // Lv 1 is below SYNERGY_MIN_DEDICATION_LEVEL (2): zero active synergies.
        award_discipline_xp(&mut d, DISCIPLINE_SMITHING, 2, reg).unwrap();
        award_discipline_xp(&mut d, DISCIPLINE_ALCHEMY, 2, reg).unwrap();
        award_discipline_xp(&mut d, DISCIPLINE_COMBAT, 2, reg).unwrap();
        assert!(evaluate_synergies(&d, &focus, reg).is_empty());

        // Raise to Lv 2+: Smithing+Alchemy, Smithing+Combat, Alchemy+Combat activate.
        award_discipline_xp(&mut d, DISCIPLINE_SMITHING, 3, reg).unwrap();
        award_discipline_xp(&mut d, DISCIPLINE_ALCHEMY, 3, reg).unwrap();
        award_discipline_xp(&mut d, DISCIPLINE_COMBAT, 3, reg).unwrap();
        let active = evaluate_synergies(&d, &focus, reg);
        let kinds: Vec<SynergyKind> = active.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            vec![
                SynergyKind::AlchemicalTempering,
                SynergyKind::BattleForged,
                SynergyKind::ElixirDuelist,
            ]
        );

        // Swap to Foraging + Alchemy + data-only Hairstyling.
        award_discipline_xp(&mut d, DISCIPLINE_FORAGING, 20, reg).unwrap(); // Lv 5
        award_discipline_xp(&mut d, DISCIPLINE_ALCHEMY, 15, reg).unwrap(); // Lv 5
        award_discipline_xp(&mut d, DISCIPLINE_HAIRSTYLING, 20, reg).unwrap(); // Lv 5
        focus
            .set_all(
                [
                    Some(DISCIPLINE_HAIRSTYLING),
                    Some(DISCIPLINE_FORAGING),
                    Some(DISCIPLINE_ALCHEMY),
                ],
                ActivityLock::None,
                reg,
            )
            .unwrap();
        let active2 = evaluate_synergies(&d, &focus, reg);
        assert_eq!(active2.len(), 3);
        assert_eq!(active2[0].kind, SynergyKind::BotanicalDistillation);
        assert_eq!(active2[0].tier, 2);
        assert_eq!(active2[1].kind, SynergyKind::DataDrivenResonance);
        assert_eq!(
            active2[1].pair,
            (DISCIPLINE_FORAGING, DISCIPLINE_HAIRSTYLING)
        );
        assert_eq!(active2[2].kind, SynergyKind::DataDrivenResonance);
        assert_eq!(
            active2[2].pair,
            (DISCIPLINE_ALCHEMY, DISCIPLINE_HAIRSTYLING)
        );

        // Prove a brand-new JSON-only discipline works with zero enum/code edits.
        let mut custom_reg = RulesRegistry::mvp();
        let tailoring = DisciplineId(42);
        custom_reg.disciplines.insert(
            tailoring,
            DisciplineDef {
                id: tailoring,
                slug: "tailoring".into(),
                max_level: 5,
                level_xp: vec![2, 5, 9, 14, 20],
                core: false,
            },
        );
        assert_eq!(custom_reg.validate(), Ok(()));
        award_discipline_xp(&mut d, tailoring, 45, &custom_reg).unwrap(); // Lv 7
        award_discipline_xp(&mut d, DISCIPLINE_HAIRSTYLING, 70, &custom_reg).unwrap(); // 90 XP -> Lv 9
        let mut custom_focus = FocusLoadout::new();
        custom_focus
            .set_all(
                [Some(tailoring), Some(DISCIPLINE_HAIRSTYLING), None],
                ActivityLock::None,
                &custom_reg,
            )
            .unwrap();
        let custom_synergies = evaluate_synergies(&d, &custom_focus, &custom_reg);
        assert_eq!(custom_synergies.len(), 1);
        assert_eq!(custom_synergies[0].kind, SynergyKind::DataDrivenResonance);
        assert_eq!(
            custom_synergies[0].pair,
            (DISCIPLINE_HAIRSTYLING, tailoring)
        );
        assert_eq!(custom_synergies[0].tier, 2);
        let mods = compute_discipline_modifiers(
            tailoring,
            &d,
            &ClassProgress::default(),
            &custom_focus,
            &custom_reg,
        );
        assert_eq!(mods.dedication_level, 7);
        assert!(mods.mastery_boost_bps > 0 && mods.mastery_boost_bps <= MAX_MASTERY_BOOST_BPS);
    }

    #[test]
    fn canonical_serde_omits_defaults_in_json_and_preserves_positional_binary() {
        let reg = RulesRegistry::builtin();
        let empty = CharacterSpecialization::default();
        assert_eq!(serde_json::to_string(&empty).unwrap(), "{}");
        assert_eq!(
            serde_json::from_str::<CharacterSpecialization>("{}").unwrap(),
            empty
        );
        let bin_empty = positional_binary::to_bytes(&empty).unwrap();
        assert!(!bin_empty.is_empty());
        assert_eq!(
            positional_binary::from_bytes::<CharacterSpecialization>(&bin_empty).unwrap(),
            empty
        );

        let mut d = Disciplines::default();
        award_discipline_xp(&mut d, DISCIPLINE_SMITHING, 5, reg).unwrap();
        award_discipline_xp(&mut d, DISCIPLINE_COMBAT, 2, reg).unwrap();
        let mut spec = CharacterSpecialization::default();
        spec.class_progress
            .switch_tier1(CLASS_ARTISAN, &d, ActivityLock::None, reg)
            .unwrap();
        // Tier-1 omits empty permanent_lineage in JSON, but encodes all fields in binary.
        let t1_json = serde_json::to_string(&spec).unwrap();
        assert!(!t1_json.contains("permanent_lineage"));
        assert!(!t1_json.contains("focus"));
        assert_eq!(
            serde_json::from_str::<CharacterSpecialization>(&t1_json).unwrap(),
            spec
        );
        let t1_bin = positional_binary::to_bytes(&spec).unwrap();
        assert_eq!(
            positional_binary::from_bytes::<CharacterSpecialization>(&t1_bin).unwrap(),
            spec
        );

        // Tier-2 + focus populates all fields and round-trips both JSON and binary.
        spec.class_progress
            .advance_class(CLASS_BLADESMITH, &d, ActivityLock::None, true, reg)
            .unwrap();
        spec.focus
            .set_all(
                [
                    Some(DISCIPLINE_SMITHING),
                    Some(DISCIPLINE_HAIRSTYLING),
                    None,
                ],
                ActivityLock::None,
                reg,
            )
            .unwrap();
        let full_json = serde_json::to_string(&spec).unwrap();
        assert!(full_json.contains("permanent_lineage"));
        assert!(full_json.contains("focus"));
        assert_eq!(
            serde_json::from_str::<CharacterSpecialization>(&full_json).unwrap(),
            spec
        );
        let full_bin = positional_binary::to_bytes(&spec).unwrap();
        assert_eq!(
            positional_binary::from_bytes::<CharacterSpecialization>(&full_bin).unwrap(),
            spec
        );
    }

    #[test]
    fn valid_with_rules_rejects_malformed_class_and_focus_states() {
        let reg = RulesRegistry::builtin();
        let d = Disciplines::default();

        // Duplicate focus slot rejected.
        let dup_focus = FocusLoadout {
            slots: [Some(DISCIPLINE_SMITHING), Some(DISCIPLINE_SMITHING), None],
        };
        assert!(!dup_focus.valid_with_rules(reg));

        // Unknown and zero focus IDs rejected.
        let zero_focus = FocusLoadout {
            slots: [Some(DisciplineId(0)), None, None],
        };
        assert!(!zero_focus.valid_with_rules(reg));
        let unknown_focus = FocusLoadout {
            slots: [Some(DisciplineId(999)), None, None],
        };
        assert!(!unknown_focus.valid_with_rules(reg));

        // Granted class without active class rejected.
        let orphan_grant = ClassProgress {
            active_class: None,
            permanent_lineage: vec![],
            granted_classes: BTreeSet::from([CLASS_VANGUARD]),
        };
        assert!(!orphan_grant.valid_with_rules(&d, reg));

        // Active Tier-1 class missing from granted_classes rejected.
        let ungranted_active = ClassProgress {
            active_class: Some(CLASS_VANGUARD),
            permanent_lineage: vec![],
            granted_classes: BTreeSet::new(),
        };
        assert!(!ungranted_active.valid_with_rules(&d, reg));

        // Tier-2 active class with empty lineage or unmet discipline prereqs rejected.
        let broken_t2 = ClassProgress {
            active_class: Some(CLASS_BLADESMITH),
            permanent_lineage: vec![],
            granted_classes: BTreeSet::from([CLASS_ARTISAN, CLASS_BLADESMITH]),
        };
        assert!(!broken_t2.valid_with_rules(&d, reg));

        let unmet_t2 = ClassProgress {
            active_class: Some(CLASS_BLADESMITH),
            permanent_lineage: vec![CLASS_ARTISAN, CLASS_BLADESMITH],
            granted_classes: BTreeSet::from([CLASS_ARTISAN, CLASS_BLADESMITH]),
        };
        assert!(!unmet_t2.valid_with_rules(&d, reg));

        // Tier-1 active class with lingering Tier-2 lineage rejected.
        let regressed = ClassProgress {
            active_class: Some(CLASS_ARTISAN),
            permanent_lineage: vec![CLASS_ARTISAN, CLASS_BLADESMITH],
            granted_classes: BTreeSet::from([CLASS_ARTISAN, CLASS_BLADESMITH]),
        };
        assert!(!regressed.valid_with_rules(&d, reg));

        // Wrong parent in lineage rejected.
        let mut qualified_d = Disciplines::default();
        award_discipline_xp(&mut qualified_d, DISCIPLINE_SMITHING, 5, reg).unwrap();
        award_discipline_xp(&mut qualified_d, DISCIPLINE_COMBAT, 2, reg).unwrap();
        let wrong_parent = ClassProgress {
            active_class: Some(CLASS_BLADESMITH),
            permanent_lineage: vec![CLASS_VANGUARD, CLASS_BLADESMITH],
            granted_classes: BTreeSet::from([CLASS_VANGUARD, CLASS_BLADESMITH]),
        };
        assert!(!wrong_parent.valid_with_rules(&qualified_d, reg));

        // Unknown JSON fields, oversized lineage, and duplicate granted_classes rejected at decode.
        assert!(serde_json::from_str::<CharacterSpecialization>(r#"{"extra":1}"#).is_err());
        assert!(
            serde_json::from_str::<ClassProgress>(
                r#"{"permanent_lineage":[1,2,3,4,5,6,7,8,9,10,11]}"#
            )
            .is_err()
        );
        assert!(serde_json::from_str::<ClassProgress>(r#"{"granted_classes":[1,1]}"#).is_err());
    }

    #[test]
    fn tier2_plus_empty_requirements_rejected_by_validation_and_advancement() {
        let mut reg = RulesRegistry::mvp();
        let empty_t2 = ClassId(250);
        reg.classes.insert(
            empty_t2,
            ClassDef {
                id: empty_t2,
                slug: "free_tier2".into(),
                tier: 2,
                parent_class: Some(CLASS_ARTISAN),
                requirements: vec![],
                unlocked_primitives: vec![PRIMITIVE_FORGE_TEMPER],
            },
        );
        assert_eq!(
            validate_specialization_registry(&reg),
            Err(SpecializationError::MissingClassRequirements(empty_t2))
        );

        let d = Disciplines::default();
        let mut progress = ClassProgress::default();
        progress
            .switch_tier1(CLASS_ARTISAN, &d, ActivityLock::None, &reg)
            .unwrap();

        assert_eq!(
            progress.preview_transition(empty_t2, &d, ActivityLock::None, &reg),
            Err(SpecializationError::MissingClassRequirements(empty_t2))
        );
        assert_eq!(
            progress.advance_class(empty_t2, &d, ActivityLock::None, true, &reg),
            Err(SpecializationError::MissingClassRequirements(empty_t2))
        );
        assert_eq!(progress.active_class(), Some(CLASS_ARTISAN));
        assert!(progress.permanent_lineage().is_empty());

        // Malformed saved progression targeting an empty-requirement Tier 2+ class is rejected.
        let malformed_saved = ClassProgress {
            active_class: Some(empty_t2),
            permanent_lineage: vec![CLASS_ARTISAN, empty_t2],
            granted_classes: BTreeSet::from([CLASS_ARTISAN, empty_t2]),
        };
        assert!(!malformed_saved.valid_with_rules(&d, &reg));

        // Zero min_level prerequisite is also rejected cleanly.
        let mut zero_req_reg = RulesRegistry::mvp();
        let zero_t2 = ClassId(251);
        zero_req_reg.classes.insert(
            zero_t2,
            ClassDef {
                id: zero_t2,
                slug: "zero_req_tier2".into(),
                tier: 2,
                parent_class: Some(CLASS_ARTISAN),
                requirements: vec![DisciplineRequirement {
                    discipline: DISCIPLINE_SMITHING,
                    min_level: 0,
                }],
                unlocked_primitives: vec![PRIMITIVE_FORGE_TEMPER],
            },
        );
        assert_eq!(
            validate_specialization_registry(&zero_req_reg),
            Err(SpecializationError::MissingClassRequirements(zero_t2))
        );
        assert_eq!(
            progress.advance_class(zero_t2, &d, ActivityLock::None, true, &zero_req_reg),
            Err(SpecializationError::MissingClassRequirements(zero_t2))
        );
    }

    #[test]
    fn permanent_lineage_validation_rejects_granted_tier1_missing_prerequisites() {
        let mut reg = RulesRegistry::mvp();
        let gated_t1 = ClassId(201);
        reg.classes.insert(
            gated_t1,
            ClassDef {
                id: gated_t1,
                slug: "gated_alchemist_t1".into(),
                tier: 1,
                parent_class: None,
                requirements: vec![DisciplineRequirement {
                    discipline: DISCIPLINE_ALCHEMY,
                    min_level: 2,
                }],
                unlocked_primitives: vec![PRIMITIVE_ALCHEMIC_DISTILL],
            },
        );
        assert_eq!(reg.validate(), Ok(()));
        assert_eq!(validate_specialization_registry(&reg), Ok(()));

        // Character qualifies for Bladesmith (Smithing Lv 2, Combat Lv 1) but NOT gated_t1 (Alchemy Lv 0).
        let mut d = Disciplines::default();
        award_discipline_xp(&mut d, DISCIPLINE_SMITHING, 5, &reg).unwrap();
        award_discipline_xp(&mut d, DISCIPLINE_COMBAT, 2, &reg).unwrap();

        let malformed = ClassProgress {
            active_class: Some(CLASS_BLADESMITH),
            permanent_lineage: vec![CLASS_ARTISAN, CLASS_BLADESMITH],
            granted_classes: BTreeSet::from([CLASS_ARTISAN, CLASS_BLADESMITH, gated_t1]),
        };
        assert!(!malformed.valid_with_rules(&d, &reg));

        // Once Alchemy Lv 2 is reached, the exact same permanent-lineage progression is valid.
        award_discipline_xp(&mut d, DISCIPLINE_ALCHEMY, 5, &reg).unwrap();
        assert!(malformed.valid_with_rules(&d, &reg));
    }

    #[test]
    fn class_requirement_above_max_dedication_level_is_rejected() {
        let mut reg = RulesRegistry::mvp();
        let eleven_level_disc = DisciplineId(43);
        let mut eleven_level_xp = DEDICATION_LEVEL_XP.to_vec();
        eleven_level_xp.push(160);
        reg.disciplines.insert(
            eleven_level_disc,
            DisciplineDef {
                id: eleven_level_disc,
                slug: "masterwork_jewelcraft".into(),
                max_level: MAX_DEDICATION_LEVEL + 1,
                level_xp: eleven_level_xp,
                core: false,
            },
        );
        let unreachable_t2 = ClassId(252);
        reg.classes.insert(
            unreachable_t2,
            ClassDef {
                id: unreachable_t2,
                slug: "mythic_jeweler".into(),
                tier: 2,
                parent_class: Some(CLASS_ARTISAN),
                requirements: vec![DisciplineRequirement {
                    discipline: eleven_level_disc,
                    min_level: MAX_DEDICATION_LEVEL + 1,
                }],
                unlocked_primitives: vec![PRIMITIVE_FORGE_TEMPER],
            },
        );
        assert_eq!(reg.validate(), Ok(()));

        let expected_err = SpecializationError::ClassRequirementExceedsMaxDedication {
            class: unreachable_t2,
            discipline: eleven_level_disc,
            required: MAX_DEDICATION_LEVEL + 1,
            max_level: MAX_DEDICATION_LEVEL,
        };
        assert_eq!(validate_specialization_registry(&reg), Err(expected_err));

        let mut d = Disciplines::default();
        award_discipline_xp(&mut d, eleven_level_disc, 200, &reg).unwrap();
        assert_eq!(
            discipline_dedication_level(&d, eleven_level_disc, &reg),
            MAX_DEDICATION_LEVEL
        );

        let mut progress = ClassProgress::default();
        progress
            .switch_tier1(CLASS_ARTISAN, &d, ActivityLock::None, &reg)
            .unwrap();
        assert_eq!(
            progress.preview_transition(unreachable_t2, &d, ActivityLock::None, &reg),
            Err(expected_err)
        );
        assert_eq!(
            progress.advance_class(unreachable_t2, &d, ActivityLock::None, true, &reg),
            Err(expected_err)
        );
        assert_eq!(progress.active_class(), Some(CLASS_ARTISAN));
        assert!(progress.permanent_lineage().is_empty());

        let malformed_saved = ClassProgress {
            active_class: Some(unreachable_t2),
            permanent_lineage: vec![CLASS_ARTISAN, unreachable_t2],
            granted_classes: BTreeSet::from([CLASS_ARTISAN, unreachable_t2]),
        };
        assert!(!malformed_saved.valid_with_rules(&d, &reg));
    }

    #[derive(Debug, Clone)]
    enum SpecOp {
        AwardXp {
            discipline: u16,
            amount: u32,
        },
        AdvanceClass {
            class_id: u16,
            lock: ActivityLock,
            confirm: bool,
        },
        SetFocusSlot {
            slot: usize,
            discipline: Option<u16>,
            lock: ActivityLock,
        },
        EquipFocus {
            discipline: u16,
            lock: ActivityLock,
        },
        UnequipFocus {
            discipline: u16,
            lock: ActivityLock,
        },
        ClearFocus {
            lock: ActivityLock,
        },
    }

    fn arb_lock() -> impl Strategy<Value = ActivityLock> {
        prop_oneof![
            4 => Just(ActivityLock::None),
            1 => Just(ActivityLock::Combat),
            1 => Just(ActivityLock::Craft),
            1 => Just(ActivityLock::CombatAndCraft),
        ]
    }

    fn arb_op() -> impl Strategy<Value = SpecOp> {
        prop_oneof![
            3 => (0u16..=7u16, 0u32..=200u32)
                .prop_map(|(discipline, amount)| SpecOp::AwardXp { discipline, amount }),
            3 => (0u16..=5u16, arb_lock(), any::<bool>())
                .prop_map(|(class_id, lock, confirm)| SpecOp::AdvanceClass {
                    class_id,
                    lock,
                    confirm,
                }),
            2 => (0usize..=4usize, prop::option::of(0u16..=7u16), arb_lock())
                .prop_map(|(slot, discipline, lock)| SpecOp::SetFocusSlot {
                    slot,
                    discipline,
                    lock,
                }),
            2 => (0u16..=7u16, arb_lock())
                .prop_map(|(discipline, lock)| SpecOp::EquipFocus { discipline, lock }),
            1 => (0u16..=7u16, arb_lock())
                .prop_map(|(discipline, lock)| SpecOp::UnequipFocus { discipline, lock }),
            1 => arb_lock().prop_map(|lock| SpecOp::ClearFocus { lock }),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        #[test]
        fn proptest_arbitrary_sequences_never_panic_overflow_or_violate_invariants(
            ops in prop::collection::vec(arb_op(), 0..80)
        ) {
            let reg = RulesRegistry::builtin();
            let mut disciplines = Disciplines::default();
            let mut spec = CharacterSpecialization::default();
            let mut seen_granted_primitives = BTreeSet::new();

            for op in ops {
                let prev_levels: [u8; 5] = MVP_DISCIPLINES
                    .map(|id| discipline_dedication_level(&disciplines, id, reg));
                let prev_spec = spec.clone();

                match op {
                    SpecOp::AwardXp { discipline, amount } => {
                        let id = DisciplineId(discipline);
                        let res = award_discipline_xp(&mut disciplines, id, amount, reg);
                        if let Ok(award) = res {
                            prop_assert!(award.new_xp >= award.previous_xp);
                            prop_assert!(award.new_level >= award.previous_level);
                            prop_assert!(award.new_level <= MAX_DEDICATION_LEVEL);
                        }
                    }
                    SpecOp::AdvanceClass { class_id, lock, confirm } => {
                        let res = spec.class_progress.advance_class(
                            ClassId(class_id),
                            &disciplines,
                            lock,
                            confirm,
                            reg,
                        );
                        match res {
                            Ok(tr) => {
                                prop_assert!(!lock.is_locked());
                                prop_assert!(!tr.resets_cooldowns);
                                for prim in tr.newly_granted_primitives {
                                    prop_assert!(
                                        seen_granted_primitives.insert(prim),
                                        "primitive {prim:?} was granted twice"
                                    );
                                }
                            }
                            Err(_) => {
                                prop_assert_eq!(&spec.class_progress, &prev_spec.class_progress);
                            }
                        }
                    }
                    SpecOp::SetFocusSlot { slot, discipline, lock } => {
                        let res = spec.focus.set_slot(
                            slot,
                            discipline.map(DisciplineId),
                            lock,
                            reg,
                        );
                        if res.is_err() {
                            prop_assert_eq!(spec.focus, prev_spec.focus);
                        }
                    }
                    SpecOp::EquipFocus { discipline, lock } => {
                        let res = spec.focus.equip(DisciplineId(discipline), lock, reg);
                        if res.is_err() {
                            prop_assert_eq!(spec.focus, prev_spec.focus);
                        }
                    }
                    SpecOp::UnequipFocus { discipline, lock } => {
                        let res = spec.focus.unequip(DisciplineId(discipline), lock);
                        if res.is_err() {
                            prop_assert_eq!(spec.focus, prev_spec.focus);
                        }
                    }
                    SpecOp::ClearFocus { lock } => {
                        let res = spec.focus.clear(lock);
                        if res.is_err() {
                            prop_assert_eq!(spec.focus, prev_spec.focus);
                        }
                    }
                }

                // Dedication levels are strictly monotonic across all operations.
                for (idx, id) in MVP_DISCIPLINES.iter().enumerate() {
                    let lvl = discipline_dedication_level(&disciplines, *id, reg);
                    prop_assert!(lvl >= prev_levels[idx]);
                    prop_assert!(lvl <= MAX_DEDICATION_LEVEL);
                    let mods = spec.modifiers_for(*id, &disciplines, reg);
                    prop_assert!(mods.mastery_boost_bps <= MAX_MASTERY_BOOST_BPS);
                    prop_assert!(mods.forge_discount_bps <= MAX_FORGE_DISCOUNT_BPS);
                    prop_assert!(mods.craft_band_bonus <= MAX_CRAFT_BAND_BONUS);
                }

                // Synergies stay bounded and canonically sorted.
                let synergies = spec.active_synergies(&disciplines, reg);
                prop_assert!(synergies.len() <= MAX_FOCUS_SLOTS);
                for win in synergies.windows(2) {
                    prop_assert!(win[0].pair < win[1].pair);
                }
                for syn in &synergies {
                    prop_assert!(syn.pair.0 < syn.pair.1);
                    prop_assert!((1..=3).contains(&syn.tier));
                    prop_assert!(syn.mastery_boost_bps <= MAX_MASTERY_BOOST_BPS);
                    prop_assert!(syn.forge_discount_bps <= MAX_FORGE_DISCOUNT_BPS);
                    prop_assert!(syn.craft_band_bonus <= MAX_CRAFT_BAND_BONUS);
                }

                // State always remains valid and round-trips JSON + positional binary.
                prop_assert!(spec.valid_with_rules(&disciplines, reg));
                let json = serde_json::to_string(&spec).unwrap();
                if spec.is_default() {
                    prop_assert_eq!(&json, "{}");
                }
                let json_back: CharacterSpecialization = serde_json::from_str(&json).unwrap();
                prop_assert_eq!(&json_back, &spec);

                let bin = positional_binary::to_bytes(&spec).unwrap();
                let bin_back: CharacterSpecialization =
                    positional_binary::from_bytes(&bin).unwrap();
                prop_assert_eq!(&bin_back, &spec);
            }
        }

        #[test]
        fn proptest_modifiers_and_synergies_are_monotonic_in_xp(
            xp_a in 0u32..=200u32,
            delta_a in 0u32..=200u32,
            xp_b in 0u32..=200u32,
            delta_b in 0u32..=200u32,
            disc_a_raw in 1u16..=5u16,
            disc_b_raw in 1u16..=5u16,
        ) {
            let reg = RulesRegistry::builtin();
            let disc_a = DisciplineId(disc_a_raw);
            let disc_b = DisciplineId(disc_b_raw);

            let mut d_lo = Disciplines::default();
            if xp_a > 0 {
                award_discipline_xp(&mut d_lo, disc_a, xp_a, reg).unwrap();
            }
            if xp_b > 0 {
                award_discipline_xp(&mut d_lo, disc_b, xp_b, reg).unwrap();
            }
            let mut d_hi = d_lo.clone();
            if delta_a > 0 {
                award_discipline_xp(&mut d_hi, disc_a, delta_a, reg).unwrap();
            }
            if delta_b > 0 {
                award_discipline_xp(&mut d_hi, disc_b, delta_b, reg).unwrap();
            }

            let mut focus = FocusLoadout::new();
            let _ = focus.equip(disc_a, ActivityLock::None, reg);
            let _ = focus.equip(disc_b, ActivityLock::None, reg);

            let syn_lo = evaluate_synergies(&d_lo, &focus, reg);
            let syn_hi = evaluate_synergies(&d_hi, &focus, reg);
            prop_assert!(syn_hi.len() >= syn_lo.len());
            if let (Some(lo), Some(hi)) = (syn_lo.first(), syn_hi.first()) {
                prop_assert!(hi.tier >= lo.tier);
                prop_assert!(hi.mastery_boost_bps >= lo.mastery_boost_bps);
                prop_assert!(hi.forge_discount_bps >= lo.forge_discount_bps);
                prop_assert!(hi.craft_band_bonus >= lo.craft_band_bonus);
            }

            let progress = ClassProgress::default();
            for id in [disc_a, disc_b] {
                let m_lo = compute_discipline_modifiers(id, &d_lo, &progress, &focus, reg);
                let m_hi = compute_discipline_modifiers(id, &d_hi, &progress, &focus, reg);
                prop_assert!(m_hi.dedication_level >= m_lo.dedication_level);
                prop_assert!(m_hi.mastery_boost_bps >= m_lo.mastery_boost_bps);
                prop_assert!(m_hi.forge_discount_bps >= m_lo.forge_discount_bps);
                prop_assert!(m_hi.craft_band_bonus >= m_lo.craft_band_bonus);
            }
        }

        #[test]
        fn proptest_malformed_focus_and_class_states_rejected_by_valid_with_rules(
            s0 in prop::option::of(0u16..=12u16),
            s1 in prop::option::of(0u16..=12u16),
            s2 in prop::option::of(0u16..=12u16),
            active_raw in prop::option::of(0u16..=8u16),
            lineage_raw in prop::collection::vec(0u16..=8u16, 0..5),
            granted_raw in prop::collection::btree_set(0u16..=8u16, 0..5),
        ) {
            let reg = RulesRegistry::builtin();
            let disciplines = Disciplines::default();

            let focus = FocusLoadout {
                slots: [
                    s0.map(DisciplineId),
                    s1.map(DisciplineId),
                    s2.map(DisciplineId),
                ],
            };
            let focus_expected = {
                let mut seen = BTreeSet::new();
                focus.slots.iter().flatten().all(|&id| {
                    id.0 != 0 && reg.discipline(id).is_some() && seen.insert(id)
                })
            };
            prop_assert_eq!(focus.valid_with_rules(reg), focus_expected);

            let class_progress = ClassProgress {
                active_class: active_raw.map(ClassId),
                permanent_lineage: lineage_raw.into_iter().map(ClassId).collect(),
                granted_classes: granted_raw.into_iter().map(ClassId).collect(),
            };
            // With empty disciplines (all Lv 0), Bladesmith (Tier 2) can never be valid.
            if class_progress.active_class == Some(CLASS_BLADESMITH)
                || !class_progress.permanent_lineage.is_empty()
            {
                prop_assert!(!class_progress.valid_with_rules(&disciplines, reg));
            }
            // Any unknown or zero class ID in active/granted/lineage must be rejected.
            let has_unknown_class = class_progress
                .active_class
                .is_some_and(|id| reg.class(id).is_none())
                || class_progress
                    .granted_classes
                    .iter()
                    .any(|&id| reg.class(id).is_none())
                || class_progress
                    .permanent_lineage
                    .iter()
                    .any(|&id| reg.class(id).is_none());
            if has_unknown_class {
                prop_assert!(!class_progress.valid_with_rules(&disciplines, reg));
            }
        }

        #[test]
        fn proptest_off_spec_dedication_parity_at_max_level(
            disc_raw in 1u16..=5u16,
            extra_xp in 0u32..=10_000u32,
            pick_artisan in any::<bool>(),
            equip_focus in any::<bool>(),
        ) {
            let reg = RulesRegistry::builtin();
            let disc = DisciplineId(disc_raw);
            let max_xp = DEDICATION_LEVEL_XP[(MAX_DEDICATION_LEVEL - 1) as usize];

            let mut d_off = Disciplines::default();
            award_discipline_xp(&mut d_off, disc, max_xp.saturating_add(extra_xp), reg).unwrap();
            let off_mods = compute_discipline_modifiers(
                disc,
                &d_off,
                &ClassProgress::default(),
                &FocusLoadout::new(),
                reg,
            );

            let mut d_spec = d_off.clone();
            award_discipline_xp(&mut d_spec, DISCIPLINE_SMITHING, 20, reg).unwrap();
            award_discipline_xp(&mut d_spec, DISCIPLINE_COMBAT, 20, reg).unwrap();
            let mut spec_class = ClassProgress::default();
            if pick_artisan {
                spec_class
                    .switch_tier1(CLASS_ARTISAN, &d_spec, ActivityLock::None, reg)
                    .unwrap();
                spec_class
                    .advance_class(CLASS_BLADESMITH, &d_spec, ActivityLock::None, true, reg)
                    .unwrap();
            } else {
                spec_class
                    .switch_tier1(CLASS_VANGUARD, &d_spec, ActivityLock::None, reg)
                    .unwrap();
            }
            let mut spec_focus = FocusLoadout::new();
            if equip_focus {
                spec_focus.equip(disc, ActivityLock::None, reg).unwrap();
            }
            let spec_mods =
                compute_discipline_modifiers(disc, &d_spec, &spec_class, &spec_focus, reg);

            prop_assert_eq!(off_mods.dedication_level, MAX_DEDICATION_LEVEL);
            prop_assert_eq!(off_mods.mastery_boost_bps, MAX_MASTERY_BOOST_BPS);
            prop_assert_eq!(off_mods.forge_discount_bps, MAX_FORGE_DISCOUNT_BPS);
            prop_assert_eq!(off_mods.craft_band_bonus, MAX_CRAFT_BAND_BONUS);
            prop_assert_eq!(off_mods.mastery_boost_bps, spec_mods.mastery_boost_bps);
            prop_assert_eq!(off_mods.forge_discount_bps, spec_mods.forge_discount_bps);
            prop_assert_eq!(off_mods.craft_band_bonus, spec_mods.craft_band_bonus);
        }
    }
}
