//! Pure-integer composable Skill Forge AST, balance compiler, and maker-stamped
//! [`TechniqueScroll`] sharing format.
//!
//! Only [`SkillRecipe`] and [`TechniqueScroll`] are persisted or sent over the
//! wire. [`CompiledSkill`] is an ephemeral, stack-allocated runtime artifact
//! derived deterministically from `(&SkillRecipe, &RulesRegistry)` and never
//! implements `Serialize` or `Deserialize`.

use crate::{
    DISCIPLINE_ALCHEMY, DISCIPLINE_COMBAT, DISCIPLINE_FORAGING, DISCIPLINE_HAIRSTYLING,
    DISCIPLINE_SMITHING, DisciplineId, DisciplineRequirement, LotId, MAX_PRIMITIVE_COOLDOWN_TICKS,
    MAX_STAMINA, Maker, RegionId, RulesDigest, RulesRegistry, TICKS_PER_SECOND, ZERO_RULES_DIGEST,
    rules_digest_serde,
};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Persisted schema version for [`SkillRecipe`].
pub const SKILL_RECIPE_SCHEMA: u16 = 1;
/// Persisted schema version for [`TechniqueScroll`].
pub const TECHNIQUE_SCROLL_VERSION: u16 = 1;
/// Maximum UTF-8 byte length of a skill recipe name.
pub const MAX_SKILL_NAME_BYTES: usize = 48;
/// Maximum JSON byte length accepted when decoding a [`SkillRecipe`].
pub const MAX_RECIPE_JSON_BYTES: usize = 2 * 1024;
/// Maximum JSON byte length accepted when decoding a [`TechniqueScroll`].
pub const MAX_SCROLL_JSON_BYTES: usize = 4 * 1024;
/// Maximum canonical binary byte length for a [`SkillRecipe`].
pub const MAX_RECIPE_BINARY_BYTES: usize = 128;
/// Maximum canonical binary byte length for a [`TechniqueScroll`].
pub const MAX_SCROLL_BINARY_BYTES: usize = 256;

// Hard balance caps (60 Hz tick clock, 600 stamina scale, integer-only math).
pub const MIN_STARTUP_TICKS: u8 = 3;
pub const MAX_STARTUP_TICKS: u8 = 30;
/// 100 ms rhythmic readability beat at 60 Hz.
pub const RHYTHMIC_SUBDIVISION_TICKS: u8 = 6;
pub const MIN_ACTIVE_TICKS: u8 = 2;
pub const MAX_ACTIVE_TICKS: u8 = 8;
pub const MIN_RECOVERY_TICKS: u8 = 8;
pub const MAX_RECOVERY_TICKS: u8 = 36;

/// Unconditional base damage threshold separating Light (`<= 18`) and Heavy (`> 18`) skills.
pub const LIGHT_DAMAGE_THRESHOLD: u16 = 18;
/// Minimum locked recovery ticks before a Light skill may be dodge-cancelled.
pub const MIN_LIGHT_PUNISH_TICKS: u8 = 4;
/// Minimum locked recovery ticks before a Heavy skill may be dodge-cancelled.
pub const MIN_HEAVY_PUNISH_TICKS: u8 = 6;

pub const MIN_STAMINA_COST: u16 = 45;
pub const MAX_STAMINA_COST: u16 = 360;
pub const MAX_BASE_DAMAGE: u16 = 36;
pub const MAX_POISE_DAMAGE: u16 = 40;
pub const MAX_CONDITIONAL_BONUS_DAMAGE: u16 = 18;
pub const MAX_CONDITIONAL_POISE_BONUS: u16 = 20;
pub const MAX_HITSTOP_TICKS: u8 = 6;
pub const MAX_STAGGER_TICKS: u8 = 24;
/// Mandatory post-stagger immunity gap (100 ms at 60 Hz) preventing stunlock chains.
pub const MIN_POST_STAGGER_IMMUNITY_TICKS: u8 = 6;
pub const HEAVY_POST_STAGGER_IMMUNITY_TICKS: u8 = 8;
pub const MAX_SKILL_COOLDOWN_TICKS: u16 = 180;

/// Hard DPS cap in permille (`38.000` including the successful trigger bonus per second).
pub const MAX_DPS_PERMILLE: u64 = 38_000;
/// Hard stamina-efficiency cap in permille (`25.000` base damage per 100 stamina).
pub const MAX_DAMAGE_PER_100_STAMINA: u64 = 25_000;

const MIN_REACH_MM: i32 = 800;
const MAX_REACH_MM: i32 = 10_000;
const MIN_RISE_MM: i32 = 300;
const MAX_RISE_MM: i32 = 2_000;
const PERMILLE: u64 = 1_000;
const STAMINA_EFFICIENCY_SCALE: u64 = 100 * PERMILLE;

const RECIPE_DIGEST_DOMAIN: &[u8] = b"elnath skill recipe v1\0";
const SCROLL_DIGEST_DOMAIN: &[u8] = b"elnath technique scroll v1\0";
const RECIPE_BINARY_MAGIC: [u8; 4] = *b"ESKR";
const SCROLL_BINARY_MAGIC: [u8; 4] = *b"ESCR";

/// Slot 1: How the technique delivers contact or pressure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Delivery {
    Thrust,
    WideCleave,
    OverheadSmash,
    SpinSweep,
    ThrownCatalyst,
    GuardPulse,
    FeintStep,
}

impl Delivery {
    pub const ALL: [Self; 7] = [
        Self::Thrust,
        Self::WideCleave,
        Self::OverheadSmash,
        Self::SpinSweep,
        Self::ThrownCatalyst,
        Self::GuardPulse,
        Self::FeintStep,
    ];

    pub const fn tag(self) -> u8 {
        match self {
            Self::Thrust => 1,
            Self::WideCleave => 2,
            Self::OverheadSmash => 3,
            Self::SpinSweep => 4,
            Self::ThrownCatalyst => 5,
            Self::GuardPulse => 6,
            Self::FeintStep => 7,
        }
    }

    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            1 => Some(Self::Thrust),
            2 => Some(Self::WideCleave),
            3 => Some(Self::OverheadSmash),
            4 => Some(Self::SpinSweep),
            5 => Some(Self::ThrownCatalyst),
            6 => Some(Self::GuardPulse),
            7 => Some(Self::FeintStep),
            _ => None,
        }
    }

    const fn short_slug(self) -> &'static str {
        match self {
            Self::Thrust => "thr",
            Self::WideCleave => "clv",
            Self::OverheadSmash => "smh",
            Self::SpinSweep => "spn",
            Self::ThrownCatalyst => "tct",
            Self::GuardPulse => "gpl",
            Self::FeintStep => "fnt",
        }
    }
}

/// Slot 2: Body positioning and displacement during execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Footwork {
    Planted,
    LungeStep,
    Backstep,
    SidestepArc,
    VaultLeap,
    GaleDash,
}

impl Footwork {
    pub const ALL: [Self; 6] = [
        Self::Planted,
        Self::LungeStep,
        Self::Backstep,
        Self::SidestepArc,
        Self::VaultLeap,
        Self::GaleDash,
    ];

    pub const fn tag(self) -> u8 {
        match self {
            Self::Planted => 1,
            Self::LungeStep => 2,
            Self::Backstep => 3,
            Self::SidestepArc => 4,
            Self::VaultLeap => 5,
            Self::GaleDash => 6,
        }
    }

    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            1 => Some(Self::Planted),
            2 => Some(Self::LungeStep),
            3 => Some(Self::Backstep),
            4 => Some(Self::SidestepArc),
            5 => Some(Self::VaultLeap),
            6 => Some(Self::GaleDash),
            _ => None,
        }
    }

    const fn short_slug(self) -> &'static str {
        match self {
            Self::Planted => "plt",
            Self::LungeStep => "lng",
            Self::Backstep => "bck",
            Self::SidestepArc => "sds",
            Self::VaultLeap => "vlt",
            Self::GaleDash => "gal",
        }
    }
}

/// Slot 3: Activation condition. Conditional triggers earn an execution-paid
/// complexity dividend strictly inside `conditional_bonus_damage` and
/// `conditional_poise_bonus`, never padded into unconditional `base_damage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Trigger {
    Immediate,
    ChargeHold,
    ComboFinisher,
    OnParryCounter,
    OnDodgeCancel,
    AirborneDrop,
}

impl Trigger {
    pub const ALL: [Self; 6] = [
        Self::Immediate,
        Self::ChargeHold,
        Self::ComboFinisher,
        Self::OnParryCounter,
        Self::OnDodgeCancel,
        Self::AirborneDrop,
    ];

    pub const fn is_conditional(self) -> bool {
        !matches!(self, Self::Immediate)
    }

    pub const fn tag(self) -> u8 {
        match self {
            Self::Immediate => 1,
            Self::ChargeHold => 2,
            Self::ComboFinisher => 3,
            Self::OnParryCounter => 4,
            Self::OnDodgeCancel => 5,
            Self::AirborneDrop => 6,
        }
    }

    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            1 => Some(Self::Immediate),
            2 => Some(Self::ChargeHold),
            3 => Some(Self::ComboFinisher),
            4 => Some(Self::OnParryCounter),
            5 => Some(Self::OnDodgeCancel),
            6 => Some(Self::AirborneDrop),
            _ => None,
        }
    }

    const fn short_slug(self) -> &'static str {
        match self {
            Self::Immediate => "imm",
            Self::ChargeHold => "chg",
            Self::ComboFinisher => "fin",
            Self::OnParryCounter => "pry",
            Self::OnDodgeCancel => "ddg",
            Self::AirborneDrop => "air",
        }
    }
}

/// Slot 4: Discipline-unlocked craft, martial, or creative modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Catalyst {
    None,
    ArmorBreak,
    HeavyEdge,
    EmberCoat,
    FrostMist,
    TonicSplash,
    MomentumCarry,
    WindPush,
    CalmFocus,
    SilkRibbonSnare,
    GroundingWard,
    SparkFlash,
}

impl Catalyst {
    pub const ALL: [Self; 12] = [
        Self::None,
        Self::ArmorBreak,
        Self::HeavyEdge,
        Self::EmberCoat,
        Self::FrostMist,
        Self::TonicSplash,
        Self::MomentumCarry,
        Self::WindPush,
        Self::CalmFocus,
        Self::SilkRibbonSnare,
        Self::GroundingWard,
        Self::SparkFlash,
    ];

    /// Unlocking [`DisciplineId`] in [`RulesRegistry`] for this catalyst, or
    /// `None` for the unadorned baseline [`Catalyst::None`].
    pub const fn unlocking_discipline(self) -> Option<DisciplineId> {
        match self {
            Self::None => None,
            Self::ArmorBreak | Self::HeavyEdge | Self::EmberCoat => Some(DISCIPLINE_SMITHING),
            Self::FrostMist | Self::TonicSplash | Self::SparkFlash => Some(DISCIPLINE_ALCHEMY),
            Self::MomentumCarry | Self::CalmFocus => Some(DISCIPLINE_COMBAT),
            Self::WindPush | Self::GroundingWard => Some(DISCIPLINE_FORAGING),
            Self::SilkRibbonSnare => Some(DISCIPLINE_HAIRSTYLING),
        }
    }

    /// Minimum discipline level required to forge this catalyst.
    pub const fn min_discipline_level(self) -> u8 {
        match self {
            Self::None => 0,
            Self::HeavyEdge | Self::SparkFlash => 2,
            Self::ArmorBreak
            | Self::EmberCoat
            | Self::FrostMist
            | Self::TonicSplash
            | Self::MomentumCarry
            | Self::WindPush
            | Self::CalmFocus
            | Self::SilkRibbonSnare
            | Self::GroundingWard => 1,
        }
    }

    /// Full [`DisciplineRequirement`] for this catalyst, if any.
    pub const fn discipline_requirement(self) -> Option<DisciplineRequirement> {
        match self.unlocking_discipline() {
            Some(discipline) => Some(DisciplineRequirement {
                discipline,
                min_level: self.min_discipline_level(),
            }),
            None => None,
        }
    }

    pub const fn tag(self) -> u8 {
        match self {
            Self::None => 0,
            Self::ArmorBreak => 1,
            Self::HeavyEdge => 2,
            Self::EmberCoat => 3,
            Self::FrostMist => 4,
            Self::TonicSplash => 5,
            Self::MomentumCarry => 6,
            Self::WindPush => 7,
            Self::CalmFocus => 8,
            Self::SilkRibbonSnare => 9,
            Self::GroundingWard => 10,
            Self::SparkFlash => 11,
        }
    }

    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::None),
            1 => Some(Self::ArmorBreak),
            2 => Some(Self::HeavyEdge),
            3 => Some(Self::EmberCoat),
            4 => Some(Self::FrostMist),
            5 => Some(Self::TonicSplash),
            6 => Some(Self::MomentumCarry),
            7 => Some(Self::WindPush),
            8 => Some(Self::CalmFocus),
            9 => Some(Self::SilkRibbonSnare),
            10 => Some(Self::GroundingWard),
            11 => Some(Self::SparkFlash),
            _ => None,
        }
    }

    const fn short_slug(self) -> &'static str {
        match self {
            Self::None => "non",
            Self::ArmorBreak => "arm",
            Self::HeavyEdge => "hvy",
            Self::EmberCoat => "emb",
            Self::FrostMist => "frs",
            Self::TonicSplash => "ton",
            Self::MomentumCarry => "mom",
            Self::WindPush => "wnd",
            Self::CalmFocus => "clm",
            Self::SilkRibbonSnare => "slk",
            Self::GroundingWard => "wrd",
            Self::SparkFlash => "spk",
        }
    }
}

/// Slot 5: Recovery transition policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum FollowUp {
    None,
    ComboLink,
    GuardFlow,
    QuickStepOut,
}

impl FollowUp {
    pub const ALL: [Self; 4] = [
        Self::None,
        Self::ComboLink,
        Self::GuardFlow,
        Self::QuickStepOut,
    ];

    pub const fn tag(self) -> u8 {
        match self {
            Self::None => 0,
            Self::ComboLink => 1,
            Self::GuardFlow => 2,
            Self::QuickStepOut => 3,
        }
    }

    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::None),
            1 => Some(Self::ComboLink),
            2 => Some(Self::GuardFlow),
            3 => Some(Self::QuickStepOut),
            _ => None,
        }
    }

    const fn short_slug(self) -> &'static str {
        match self {
            Self::None => "non",
            Self::ComboLink => "cmb",
            Self::GuardFlow => "grd",
            Self::QuickStepOut => "qst",
        }
    }
}

/// Persisted 5-slot composable skill AST.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillRecipe {
    pub schema: u16,
    pub name: String,
    pub delivery: Delivery,
    pub footwork: Footwork,
    pub trigger: Trigger,
    pub catalyst: Catalyst,
    pub follow_up: FollowUp,
}

impl SkillRecipe {
    pub fn new(
        name: impl Into<String>,
        delivery: Delivery,
        footwork: Footwork,
        trigger: Trigger,
        catalyst: Catalyst,
        follow_up: FollowUp,
    ) -> Self {
        Self {
            schema: SKILL_RECIPE_SCHEMA,
            name: name.into(),
            delivery,
            footwork,
            trigger,
            catalyst,
            follow_up,
        }
    }

    /// Construct a recipe with a deterministic canonical name derived from the
    /// five slot codes.
    pub fn from_slots(
        delivery: Delivery,
        footwork: Footwork,
        trigger: Trigger,
        catalyst: Catalyst,
        follow_up: FollowUp,
    ) -> Self {
        let name = format!(
            "sk_{}_{}_{}_{}_{}",
            delivery.short_slug(),
            footwork.short_slug(),
            trigger.short_slug(),
            catalyst.short_slug(),
            follow_up.short_slug(),
        );
        Self::new(name, delivery, footwork, trigger, catalyst, follow_up)
    }

    /// Validate schema version and bounded ASCII name without checking registry
    /// membership or balance rules.
    pub fn validate_structure(&self) -> Result<(), ForgeError> {
        if self.schema != SKILL_RECIPE_SCHEMA {
            return Err(ForgeError::UnsupportedSchema(self.schema));
        }
        if !valid_skill_name(&self.name) {
            return Err(ForgeError::InvalidName);
        }
        Ok(())
    }

    /// Canonical, deterministic BLAKE3 digest of this recipe. Allocation-free.
    pub fn recipe_digest(&self) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        hasher.update(RECIPE_DIGEST_DOMAIN);
        hash_recipe_fields(&mut hasher, self);
        *hasher.finalize().as_bytes()
    }

    pub fn to_json(&self) -> Result<Vec<u8>, ForgeError> {
        self.validate_structure()?;
        serde_json::to_vec(self).map_err(|_| ForgeError::InvalidCanonicalEncoding)
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, ForgeError> {
        if bytes.len() > MAX_RECIPE_JSON_BYTES {
            return Err(ForgeError::InvalidCanonicalEncoding);
        }
        let recipe: Self =
            serde_json::from_slice(bytes).map_err(|_| ForgeError::InvalidCanonicalEncoding)?;
        recipe.validate_structure()?;
        Ok(recipe)
    }

    /// Encode into fixed-width little-endian canonical binary bytes.
    pub fn to_canonical_bytes(&self) -> Result<Vec<u8>, ForgeError> {
        self.validate_structure()?;
        let mut out = Vec::with_capacity(14 + self.name.len());
        out.extend_from_slice(&RECIPE_BINARY_MAGIC);
        write_recipe_binary(&mut out, self);
        Ok(out)
    }

    /// Decode from fixed-width little-endian canonical binary bytes.
    pub fn from_canonical_bytes(bytes: &[u8]) -> Result<Self, ForgeError> {
        if bytes.len() > MAX_RECIPE_BINARY_BYTES {
            return Err(ForgeError::InvalidCanonicalEncoding);
        }
        let mut reader = ByteReader::new(bytes);
        if reader.read_array::<4>()? != RECIPE_BINARY_MAGIC {
            return Err(ForgeError::InvalidCanonicalEncoding);
        }
        let recipe = read_recipe_binary(&mut reader)?;
        if !reader.is_empty() {
            return Err(ForgeError::InvalidCanonicalEncoding);
        }
        recipe.validate_structure()?;
        Ok(recipe)
    }
}

/// Strict wire serde adapter for [`Maker`] that enforces
/// `#[serde(deny_unknown_fields)]` on nested resident [`LotId`] and [`RegionId`]
/// objects in JSON without mutating `region.rs`.
mod strict_maker_serde {
    use crate::{LotId, Maker, RegionId};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct StrictRegionId {
        seed: u64,
        x: i32,
        z: i32,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct StrictLotId {
        region: StrictRegionId,
        slot: u8,
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StrictMakerJson {
        Actor(usize),
        Resident(StrictLotId),
    }

    pub fn serialize<S: Serializer>(maker: &Maker, s: S) -> Result<S::Ok, S::Error> {
        maker.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Maker, D::Error> {
        if d.is_human_readable() {
            match StrictMakerJson::deserialize(d)? {
                StrictMakerJson::Actor(slot) => Ok(Maker::Actor(slot)),
                StrictMakerJson::Resident(lot) => Ok(Maker::Resident(LotId {
                    region: RegionId {
                        seed: lot.region.seed,
                        x: lot.region.x,
                        z: lot.region.z,
                    },
                    slot: lot.slot,
                })),
            }
        } else {
            Maker::deserialize(d)
        }
    }
}

/// Maker-stamped shareable/tradeable skill scroll binding a [`SkillRecipe`] to
/// the exact [`RulesDigest`] under which it was inscribed and a canonical
/// `scroll_digest` covering every persisted field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TechniqueScroll {
    pub version: u16,
    pub recipe: SkillRecipe,
    #[serde(with = "strict_maker_serde")]
    pub maker_id: Maker,
    pub tick_inscribed: u64,
    #[serde(with = "rules_digest_serde")]
    pub rules_digest: RulesDigest,
    #[serde(with = "rules_digest_serde")]
    pub scroll_digest: [u8; 32],
}

impl TechniqueScroll {
    /// Validate and compile `recipe` against `registry`, then stamp a tradeable
    /// scroll bound to `registry.rules_digest()` and its canonical content digest.
    pub fn inscribe(
        recipe: SkillRecipe,
        maker_id: Maker,
        tick_inscribed: u64,
        registry: &RulesRegistry,
    ) -> Result<Self, ForgeError> {
        let compiled = compile_skill(&recipe, registry)?;
        if compiled.rules_digest == ZERO_RULES_DIGEST {
            return Err(ForgeError::ZeroRulesDigest);
        }
        let mut scroll = Self {
            version: TECHNIQUE_SCROLL_VERSION,
            recipe,
            maker_id,
            tick_inscribed,
            rules_digest: compiled.rules_digest,
            scroll_digest: [0u8; 32],
        };
        scroll.scroll_digest = scroll.compute_scroll_digest();
        Ok(scroll)
    }

    fn verify_envelope(&self) -> Result<(), ForgeError> {
        if self.version != TECHNIQUE_SCROLL_VERSION {
            return Err(ForgeError::InvalidScrollVersion(self.version));
        }
        if self.rules_digest == ZERO_RULES_DIGEST {
            return Err(ForgeError::ZeroRulesDigest);
        }
        self.recipe.validate_structure()?;
        if self.scroll_digest != self.compute_scroll_digest() {
            return Err(ForgeError::ScrollDigestMismatch);
        }
        Ok(())
    }

    /// Validate scroll version, exact [`RulesDigest`] match, canonical
    /// `scroll_digest` integrity over every persisted field, and recompile the
    /// embedded [`SkillRecipe`] against `registry`.
    pub fn validate(&self, registry: &RulesRegistry) -> Result<CompiledSkill, ForgeError> {
        if self.version != TECHNIQUE_SCROLL_VERSION {
            return Err(ForgeError::InvalidScrollVersion(self.version));
        }
        if self.rules_digest == ZERO_RULES_DIGEST {
            return Err(ForgeError::ZeroRulesDigest);
        }
        let expected_digest = registry.rules_digest();
        if self.rules_digest != expected_digest {
            return Err(ForgeError::RulesDigestMismatch);
        }
        self.recipe.validate_structure()?;
        if self.scroll_digest != self.compute_scroll_digest() {
            return Err(ForgeError::ScrollDigestMismatch);
        }
        compile_skill(&self.recipe, registry)
    }

    /// Validate against `registry` and additionally require the verified scroll
    /// digest to match a caller-supplied trusted `expected_scroll_digest`.
    pub fn validate_with_digest(
        &self,
        registry: &RulesRegistry,
        expected_scroll_digest: [u8; 32],
    ) -> Result<CompiledSkill, ForgeError> {
        let compiled = self.validate(registry)?;
        if self.scroll_digest != expected_scroll_digest {
            return Err(ForgeError::ScrollDigestMismatch);
        }
        Ok(compiled)
    }

    /// Compute the canonical, deterministic BLAKE3 digest over the scroll
    /// version, recipe, maker provenance, inscription tick, and rules digest.
    pub fn compute_scroll_digest(&self) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        hasher.update(SCROLL_DIGEST_DOMAIN);
        hasher.update(&self.version.to_le_bytes());
        hash_recipe_fields(&mut hasher, &self.recipe);
        match self.maker_id {
            Maker::Actor(slot) => {
                hasher.update(&[0u8]);
                hasher.update(&(slot as u64).to_le_bytes());
            }
            Maker::Resident(lot) => {
                hasher.update(&[1u8]);
                hasher.update(&lot.region.seed.to_le_bytes());
                hasher.update(&lot.region.x.to_le_bytes());
                hasher.update(&lot.region.z.to_le_bytes());
                hasher.update(&[lot.slot]);
            }
        }
        hasher.update(&self.tick_inscribed.to_le_bytes());
        hasher.update(&self.rules_digest);
        *hasher.finalize().as_bytes()
    }

    /// Canonical, deterministic BLAKE3 digest over the scroll and provenance.
    pub fn scroll_digest(&self) -> [u8; 32] {
        self.compute_scroll_digest()
    }

    pub fn to_json(&self) -> Result<Vec<u8>, ForgeError> {
        self.verify_envelope()?;
        serde_json::to_vec(self).map_err(|_| ForgeError::InvalidCanonicalEncoding)
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, ForgeError> {
        if bytes.len() > MAX_SCROLL_JSON_BYTES {
            return Err(ForgeError::InvalidCanonicalEncoding);
        }
        let scroll: Self =
            serde_json::from_slice(bytes).map_err(|_| ForgeError::InvalidCanonicalEncoding)?;
        scroll.verify_envelope()?;
        Ok(scroll)
    }

    /// Encode into fixed-width little-endian canonical binary bytes.
    pub fn to_canonical_bytes(&self) -> Result<Vec<u8>, ForgeError> {
        self.verify_envelope()?;
        let mut out = Vec::with_capacity(112 + self.recipe.name.len());
        out.extend_from_slice(&SCROLL_BINARY_MAGIC);
        out.extend_from_slice(&self.version.to_le_bytes());
        write_recipe_binary(&mut out, &self.recipe);
        match self.maker_id {
            Maker::Actor(slot) => {
                let slot_u64 =
                    u64::try_from(slot).map_err(|_| ForgeError::InvalidCanonicalEncoding)?;
                out.push(0u8);
                out.extend_from_slice(&slot_u64.to_le_bytes());
            }
            Maker::Resident(lot) => {
                out.push(1u8);
                out.extend_from_slice(&lot.region.seed.to_le_bytes());
                out.extend_from_slice(&lot.region.x.to_le_bytes());
                out.extend_from_slice(&lot.region.z.to_le_bytes());
                out.push(lot.slot);
            }
        }
        out.extend_from_slice(&self.tick_inscribed.to_le_bytes());
        out.extend_from_slice(&self.rules_digest);
        out.extend_from_slice(&self.scroll_digest);
        Ok(out)
    }

    /// Decode from fixed-width little-endian canonical binary bytes.
    pub fn from_canonical_bytes(bytes: &[u8]) -> Result<Self, ForgeError> {
        if bytes.len() > MAX_SCROLL_BINARY_BYTES {
            return Err(ForgeError::InvalidCanonicalEncoding);
        }
        let mut reader = ByteReader::new(bytes);
        if reader.read_array::<4>()? != SCROLL_BINARY_MAGIC {
            return Err(ForgeError::InvalidCanonicalEncoding);
        }
        let version = reader.read_u16()?;
        if version != TECHNIQUE_SCROLL_VERSION {
            return Err(ForgeError::InvalidScrollVersion(version));
        }
        let recipe = read_recipe_binary(&mut reader)?;
        recipe.validate_structure()?;
        let maker_tag = reader.read_u8()?;
        let maker_id = match maker_tag {
            0 => {
                let slot_u64 = reader.read_u64()?;
                let slot =
                    usize::try_from(slot_u64).map_err(|_| ForgeError::InvalidCanonicalEncoding)?;
                Maker::Actor(slot)
            }
            1 => {
                let seed = reader.read_u64()?;
                let x = reader.read_i32()?;
                let z = reader.read_i32()?;
                let slot = reader.read_u8()?;
                Maker::Resident(LotId {
                    region: RegionId { seed, x, z },
                    slot,
                })
            }
            _ => return Err(ForgeError::InvalidCanonicalEncoding),
        };
        let tick_inscribed = reader.read_u64()?;
        let rules_digest = reader.read_array::<32>()?;
        let scroll_digest = reader.read_array::<32>()?;
        if !reader.is_empty() {
            return Err(ForgeError::InvalidCanonicalEncoding);
        }
        let scroll = Self {
            version,
            recipe,
            maker_id,
            tick_inscribed,
            rules_digest,
            scroll_digest,
        };
        scroll.verify_envelope()?;
        Ok(scroll)
    }
}

/// Weight classification derived from unconditional `base_damage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillWeight {
    /// `base_damage <= 18` (minimum 4-tick locked dodge-cancel punish window).
    Light,
    /// `base_damage > 18` (minimum 6-tick locked dodge-cancel punish window).
    Heavy,
}

/// Pure-integer gameplay effect carried by the recipe's [`Catalyst`] slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalystEffect {
    None,
    ArmorShred {
        reduction_permille: u16,
        duration_ticks: u16,
    },
    HeavyEdge {
        guard_chip_permille: u16,
    },
    Burn {
        tick_damage: u16,
        pulses: u8,
        interval_ticks: u16,
    },
    Chill {
        slow_permille: u16,
        duration_ticks: u16,
    },
    TonicMist {
        heal_hp: u16,
        stamina_restore: u16,
    },
    Momentum {
        extra_forward_mm: i32,
        next_startup_bonus_ticks: u8,
    },
    Knockback {
        push_mm: u32,
    },
    Focus {
        guard_stability_permille: u16,
        duration_ticks: u16,
    },
    Snare {
        root_ticks: u8,
        pull_mm: u32,
    },
    Ward {
        poise_shield: u16,
        duration_ticks: u16,
    },
    Flash {
        dazzle_ticks: u8,
        radius_mm: u32,
    },
}

/// Illegal self-loop or recursive trigger combination rejected at compile time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecursiveTriggerKind {
    ParryCounterGuardPulse,
    ParryCounterGuardFlow,
    DodgeCancelFeintStep,
    DodgeCancelQuickStepOut,
    ComboFinisherSelfLink,
}

/// Deterministic compilation or decoding error returned by the Skill Forge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForgeError {
    UnsupportedSchema(u16),
    InvalidName,
    UnknownDiscipline(DisciplineId),
    DisciplineLevelExceedsMax {
        discipline: DisciplineId,
        required: u8,
        max_level: u8,
    },
    RecursiveTrigger(RecursiveTriggerKind),
    InvalidScrollVersion(u16),
    RulesDigestMismatch,
    ZeroRulesDigest,
    ScrollDigestMismatch,
    InvalidCanonicalEncoding,
}

impl fmt::Display for ForgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedSchema(v) => write!(f, "unsupported skill recipe schema {v}"),
            Self::InvalidName => f.write_str("invalid skill recipe name"),
            Self::UnknownDiscipline(id) => write!(f, "unknown discipline {}", id.0),
            Self::DisciplineLevelExceedsMax {
                discipline,
                required,
                max_level,
            } => write!(
                f,
                "catalyst requires discipline {} level {required} above max {max_level}",
                discipline.0
            ),
            Self::RecursiveTrigger(kind) => write!(f, "recursive trigger rejected: {kind:?}"),
            Self::InvalidScrollVersion(v) => write!(f, "unsupported technique scroll version {v}"),
            Self::RulesDigestMismatch => f.write_str("technique scroll rules digest mismatch"),
            Self::ZeroRulesDigest => f.write_str("technique scroll rules digest cannot be zero"),
            Self::ScrollDigestMismatch => f.write_str("technique scroll content digest mismatch"),
            Self::InvalidCanonicalEncoding => f.write_str("invalid skill forge encoding"),
        }
    }
}

impl std::error::Error for ForgeError {}

/// Ephemeral compiled combat descriptor produced by [`compile_skill`].
///
/// Intentionally does NOT implement `Serialize` or `Deserialize`: only the
/// source [`SkillRecipe`] AST and [`TechniqueScroll`] are persisted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompiledSkill {
    pub recipe_digest: [u8; 32],
    pub rules_digest: RulesDigest,
    pub delivery: Delivery,
    pub footwork: Footwork,
    pub trigger: Trigger,
    pub catalyst: Catalyst,
    pub follow_up: FollowUp,
    pub required_discipline: Option<DisciplineRequirement>,
    pub weight: SkillWeight,
    pub startup_ticks: u8,
    pub active_ticks: u8,
    pub recovery_ticks: u8,
    /// Locked recovery ticks before dodge-cancelling is allowed (`>= 4` Light, `>= 6` Heavy).
    pub dodge_cancel_lock_ticks: u8,
    /// Locked recovery ticks before guard-cancelling is allowed.
    pub guard_cancel_lock_ticks: u8,
    /// Recovery tick at which a [`FollowUp::ComboLink`] may chain, if enabled.
    pub combo_cancel_tick: Option<u8>,
    pub hitstop_ticks: u8,
    /// Target flinch/stagger duration on clean contact. Strictly `< cooldown_ticks`.
    pub stagger_ticks: u8,
    /// Mandatory post-stagger immunity gap applied after stagger finishes.
    pub post_stagger_immunity_ticks: u8,
    pub cooldown_ticks: u16,
    pub stamina_cost: u16,
    /// Unconditional base damage on contact (`<= 36`). Never padded by conditional triggers.
    pub base_damage: u16,
    pub poise_damage: u16,
    /// Execution-paid damage bonus awarded ONLY when a conditional trigger succeeds.
    pub conditional_bonus_damage: u16,
    /// Execution-paid poise bonus awarded ONLY when a conditional trigger succeeds.
    pub conditional_poise_bonus: u16,
    pub reach_mm: u32,
    pub cos_half_permille: i16,
    pub rise_mm: u32,
    pub displacement_forward_mm: i32,
    pub displacement_lateral_mm: i32,
    pub displacement_vertical_mm: i32,
    pub catalyst_effect: CatalystEffect,
    /// Always `false`: compiled skills never recursively retrigger reactive skills.
    pub allow_recursive_trigger: bool,
}

impl CompiledSkill {
    /// Total animation ticks across startup, active, and full recovery.
    pub const fn total_frame_ticks(&self) -> u16 {
        (self.startup_ticks as u16) + (self.active_ticks as u16) + (self.recovery_ticks as u16)
    }

    /// Shortest repeatable action cycle, accounting for [`FollowUp::ComboLink`].
    pub const fn min_chain_ticks(&self) -> u16 {
        let chain_recovery = match self.combo_cancel_tick {
            Some(tick) => tick,
            None => self.recovery_ticks,
        };
        (self.startup_ticks as u16) + (self.active_ticks as u16) + (chain_recovery as u16)
    }

    /// Minimum legal locked dodge-cancel punish window for this skill's weight.
    pub const fn min_punish_window_ticks(&self) -> u8 {
        min_punish_for_damage(self.base_damage)
    }

    pub const fn is_heavy(&self) -> bool {
        self.base_damage > LIGHT_DAMAGE_THRESHOLD
    }

    /// Integer-truncated unconditional DPS in permille over [`Self::min_chain_ticks`].
    pub const fn dps_permille(&self) -> u64 {
        let cycle = self.min_chain_ticks() as u64;
        if cycle == 0 {
            return 0;
        }
        (self.base_damage as u64) * (TICKS_PER_SECOND as u64) * PERMILLE / cycle
    }

    /// Integer-truncated unconditional damage per 100 stamina in permille.
    pub const fn damage_per_100_stamina_permille(&self) -> u64 {
        let cost = self.stamina_cost as u64;
        if cost == 0 {
            return 0;
        }
        (self.base_damage as u64) * STAMINA_EFFICIENCY_SCALE / cost
    }

    /// Unconditional base damage per stamina as an exact ratio. Trigger
    /// bonuses are excluded.
    pub const fn base_efficiency(&self) -> EfficiencyRatio {
        EfficiencyRatio {
            damage: self.base_damage,
            stamina: self.stamina_cost,
        }
    }

    /// Verify every balance cap, timing window, stunlock gap, and trigger rule.
    pub const fn is_valid(&self) -> bool {
        let min_punish = self.min_punish_window_ticks();
        let expected_weight = if self.base_damage <= LIGHT_DAMAGE_THRESHOLD {
            SkillWeight::Light
        } else {
            SkillWeight::Heavy
        };
        let weight_ok = matches!(
            (self.weight, expected_weight),
            (SkillWeight::Light, SkillWeight::Light) | (SkillWeight::Heavy, SkillWeight::Heavy)
        );
        let combo_ok = match self.combo_cancel_tick {
            Some(tick) => tick >= min_punish && tick <= self.recovery_ticks,
            None => true,
        };
        let chain_ticks = self.min_chain_ticks() as u64;
        let frame_ticks = self.total_frame_ticks();
        let dps_ok = chain_ticks > 0
            && (self.base_damage as u64 + self.conditional_bonus_damage as u64)
                * (TICKS_PER_SECOND as u64)
                * PERMILLE
                <= MAX_DPS_PERMILLE * chain_ticks;
        let stam_eff_ok = self.stamina_cost > 0
            && (self.base_damage as u64) * STAMINA_EFFICIENCY_SCALE
                <= MAX_DAMAGE_PER_100_STAMINA * (self.stamina_cost as u64);
        let conditional_ok = if self.trigger.is_conditional() {
            self.conditional_bonus_damage <= MAX_CONDITIONAL_BONUS_DAMAGE
                && self.conditional_poise_bonus <= MAX_CONDITIONAL_POISE_BONUS
        } else {
            self.conditional_bonus_damage == 0 && self.conditional_poise_bonus == 0
        };
        let stunlock_ok = (self.stagger_ticks as u16) < self.cooldown_ticks
            && self.post_stagger_immunity_ticks >= MIN_POST_STAGGER_IMMUNITY_TICKS
            && (self.stagger_ticks as u16) + (self.post_stagger_immunity_ticks as u16)
                <= self.cooldown_ticks;

        weight_ok
            && self.startup_ticks >= MIN_STARTUP_TICKS
            && self.startup_ticks <= MAX_STARTUP_TICKS
            && self.active_ticks >= MIN_ACTIVE_TICKS
            && self.active_ticks <= MAX_ACTIVE_TICKS
            && self.recovery_ticks >= MIN_RECOVERY_TICKS
            && self.recovery_ticks <= MAX_RECOVERY_TICKS
            && self.dodge_cancel_lock_ticks >= min_punish
            && self.dodge_cancel_lock_ticks <= self.recovery_ticks
            && self.guard_cancel_lock_ticks >= min_punish
            && self.guard_cancel_lock_ticks <= self.recovery_ticks
            && combo_ok
            && self.hitstop_ticks <= MAX_HITSTOP_TICKS
            && self.stagger_ticks <= MAX_STAGGER_TICKS
            && self.cooldown_ticks >= frame_ticks
            && self.cooldown_ticks <= MAX_PRIMITIVE_COOLDOWN_TICKS
            && self.stamina_cost >= MIN_STAMINA_COST
            && self.stamina_cost <= MAX_STAMINA_COST
            && self.stamina_cost <= MAX_STAMINA
            && self.base_damage <= MAX_BASE_DAMAGE
            && self.poise_damage <= MAX_POISE_DAMAGE
            && dps_ok
            && stam_eff_ok
            && conditional_ok
            && stunlock_ok
            && !self.allow_recursive_trigger
            && self.cos_half_permille >= -1_000
            && self.cos_half_permille <= 1_000
            && self.reach_mm >= MIN_REACH_MM as u32
            && self.reach_mm <= MAX_REACH_MM as u32
            && self.rise_mm >= MIN_RISE_MM as u32
            && self.rise_mm <= MAX_RISE_MM as u32
    }
}

/// Exact `damage / stamina` of a compiled technique, compared by
/// cross-multiplication so no rounding can create or hide a tie.
#[derive(Debug, Clone, Copy)]
pub struct EfficiencyRatio {
    pub damage: u16,
    /// Never zero for a compiled skill (`>= MIN_STAMINA_COST`).
    pub stamina: u16,
}

impl Ord for EfficiencyRatio {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (u32::from(self.damage) * u32::from(other.stamina))
            .cmp(&(u32::from(other.damage) * u32::from(self.stamina)))
    }
}

impl PartialOrd for EfficiencyRatio {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Equal value, so `12/100` equals `24/200`.
impl PartialEq for EfficiencyRatio {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for EfficiencyRatio {}

/// Two legal previews in display order. One has strictly more base damage and
/// the other strictly more base damage per stamina.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContrastingPair {
    pub cases: [CompiledSkill; 2],
}

impl ContrastingPair {
    /// The same two cases in the other display order.
    pub const fn reversed(self) -> Self {
        let [first, second] = self.cases;
        Self {
            cases: [second, first],
        }
    }

    /// Display index of the case that buys more base damage per stamina.
    pub fn more_efficient(&self) -> usize {
        usize::from(self.cases[1].base_efficiency() > self.cases[0].base_efficiency())
    }
}

/// Contrasting cases (Schwartz, Chase, Oppezzo & Chin, 2011) around `anchor`:
/// a partner that makes "hits harder" and "hits more per stamina" disagree.
///
/// Read-only. The partner changes as few of delivery, footwork and follow-up as
/// possible (one, else two), and among those takes the widest efficiency gap,
/// the first in `ALL` order on a tie. Trigger and catalyst stay the anchor's,
/// so the partner needs no other discipline. `cases[0]` is the anchor. Returns
/// `Ok(None)` when no such partner exists, and the anchor's error when the
/// anchor does not compile.
pub fn contrasting_efficiency_pair(
    anchor: &SkillRecipe,
    registry: &RulesRegistry,
) -> Result<Option<ContrastingPair>, ForgeError> {
    let own = compile_skill(anchor, registry)?;
    let own_ratio = own.base_efficiency();
    // Fewest changed slots, then the partner and its gap from the anchor.
    let mut best: Option<(u8, CompiledSkill, u32)> = None;
    for delivery in Delivery::ALL {
        for footwork in Footwork::ALL {
            for follow_up in FollowUp::ALL {
                let changed = u8::from(delivery != own.delivery)
                    + u8::from(footwork != own.footwork)
                    + u8::from(follow_up != own.follow_up);
                if changed == 0 || changed > 2 || best.is_some_and(|(n, ..)| changed > n) {
                    continue;
                }
                let recipe = SkillRecipe::from_slots(
                    delivery,
                    footwork,
                    own.trigger,
                    own.catalyst,
                    follow_up,
                );
                let Ok(other) = compile_skill(&recipe, registry) else {
                    continue;
                };
                let ratio = other.base_efficiency();
                let contrasts = (other.base_damage > own.base_damage && ratio < own_ratio)
                    || (other.base_damage < own.base_damage && ratio > own_ratio);
                if !contrasts {
                    continue;
                }
                // Numerator of the gap; its denominator is the two staminas,
                // and the anchor's is shared by every candidate.
                let gap = (u32::from(ratio.damage) * u32::from(own_ratio.stamina))
                    .abs_diff(u32::from(own_ratio.damage) * u32::from(ratio.stamina));
                let wider = best.is_none_or(|(n, held, held_gap)| {
                    changed < n
                        || u64::from(gap) * u64::from(held.stamina_cost)
                            > u64::from(held_gap) * u64::from(other.stamina_cost)
                });
                if wider {
                    best = Some((changed, other, gap));
                }
            }
        }
    }
    Ok(best.map(|(_, other, _)| ContrastingPair {
        cases: [own, other],
    }))
}

/// Curated MVP Signature Combined Skill for the Tier-2 `Bladesmith` class:
/// a Smithing-tempered, charge-held crescent cleave flowing directly into guard.
pub fn signature_bladesmith_crescent() -> SkillRecipe {
    SkillRecipe::new(
        "bladesmith_crescent",
        Delivery::WideCleave,
        Footwork::SidestepArc,
        Trigger::ChargeHold,
        Catalyst::HeavyEdge,
        FollowUp::GuardFlow,
    )
}

/// Compile the curated MVP signature skill through the standard validator.
pub fn compile_signature_bladesmith_crescent(
    registry: &RulesRegistry,
) -> Result<CompiledSkill, ForgeError> {
    compile_skill(&signature_bladesmith_crescent(), registry)
}

/// Check whether a slot combination forms a forbidden recursive trigger loop.
pub const fn detect_recursive_trigger(
    delivery: Delivery,
    trigger: Trigger,
    follow_up: FollowUp,
) -> Option<RecursiveTriggerKind> {
    match (trigger, delivery, follow_up) {
        (Trigger::OnParryCounter, Delivery::GuardPulse, _) => {
            Some(RecursiveTriggerKind::ParryCounterGuardPulse)
        }
        (Trigger::OnParryCounter, _, FollowUp::GuardFlow) => {
            Some(RecursiveTriggerKind::ParryCounterGuardFlow)
        }
        (Trigger::OnDodgeCancel, Delivery::FeintStep, _) => {
            Some(RecursiveTriggerKind::DodgeCancelFeintStep)
        }
        (Trigger::OnDodgeCancel, _, FollowUp::QuickStepOut) => {
            Some(RecursiveTriggerKind::DodgeCancelQuickStepOut)
        }
        (Trigger::ComboFinisher, _, FollowUp::ComboLink) => {
            Some(RecursiveTriggerKind::ComboFinisherSelfLink)
        }
        _ => None,
    }
}

/// Compile a persisted 5-slot [`SkillRecipe`] against `registry` into a
/// bounded, pure-integer [`CompiledSkill`]. Allocation-free and panic-free.
pub fn compile_skill(
    recipe: &SkillRecipe,
    registry: &RulesRegistry,
) -> Result<CompiledSkill, ForgeError> {
    recipe.validate_structure()?;

    let Some(combat_def) = registry.discipline(DISCIPLINE_COMBAT) else {
        return Err(ForgeError::UnknownDiscipline(DISCIPLINE_COMBAT));
    };
    if combat_def.max_level == 0 {
        return Err(ForgeError::DisciplineLevelExceedsMax {
            discipline: DISCIPLINE_COMBAT,
            required: 1,
            max_level: 0,
        });
    }

    let required_discipline = recipe.catalyst.discipline_requirement();
    if let Some(req) = required_discipline {
        let Some(def) = registry.discipline(req.discipline) else {
            return Err(ForgeError::UnknownDiscipline(req.discipline));
        };
        if req.min_level > def.max_level {
            return Err(ForgeError::DisciplineLevelExceedsMax {
                discipline: req.discipline,
                required: req.min_level,
                max_level: def.max_level,
            });
        }
    }

    if let Some(kind) = detect_recursive_trigger(recipe.delivery, recipe.trigger, recipe.follow_up)
    {
        return Err(ForgeError::RecursiveTrigger(kind));
    }

    // Compute the Immediate baseline's unconditional base_damage so no
    // conditional trigger can ever inflate unconditional base_damage above it.
    let immediate_base_cap = if recipe.trigger.is_conditional() {
        compile_core_stats(
            recipe.delivery,
            recipe.footwork,
            Trigger::Immediate,
            recipe.catalyst,
            recipe.follow_up,
            MAX_BASE_DAMAGE,
        )
        .base_damage
    } else {
        MAX_BASE_DAMAGE
    };

    let stats = compile_core_stats(
        recipe.delivery,
        recipe.footwork,
        recipe.trigger,
        recipe.catalyst,
        recipe.follow_up,
        immediate_base_cap,
    );

    Ok(CompiledSkill {
        recipe_digest: recipe.recipe_digest(),
        rules_digest: registry.rules_digest(),
        delivery: recipe.delivery,
        footwork: recipe.footwork,
        trigger: recipe.trigger,
        catalyst: recipe.catalyst,
        follow_up: recipe.follow_up,
        required_discipline,
        weight: stats.weight,
        startup_ticks: stats.startup_ticks,
        active_ticks: stats.active_ticks,
        recovery_ticks: stats.recovery_ticks,
        dodge_cancel_lock_ticks: stats.dodge_cancel_lock_ticks,
        guard_cancel_lock_ticks: stats.guard_cancel_lock_ticks,
        combo_cancel_tick: stats.combo_cancel_tick,
        hitstop_ticks: stats.hitstop_ticks,
        stagger_ticks: stats.stagger_ticks,
        post_stagger_immunity_ticks: stats.post_stagger_immunity_ticks,
        cooldown_ticks: stats.cooldown_ticks,
        stamina_cost: stats.stamina_cost,
        base_damage: stats.base_damage,
        poise_damage: stats.poise_damage,
        conditional_bonus_damage: stats.conditional_bonus_damage,
        conditional_poise_bonus: stats.conditional_poise_bonus,
        reach_mm: stats.reach_mm,
        cos_half_permille: stats.cos_half_permille,
        rise_mm: stats.rise_mm,
        displacement_forward_mm: stats.displacement_forward_mm,
        displacement_lateral_mm: stats.displacement_lateral_mm,
        displacement_vertical_mm: stats.displacement_vertical_mm,
        catalyst_effect: stats.catalyst_effect,
        allow_recursive_trigger: false,
    })
}

struct CoreStats {
    weight: SkillWeight,
    startup_ticks: u8,
    active_ticks: u8,
    recovery_ticks: u8,
    dodge_cancel_lock_ticks: u8,
    guard_cancel_lock_ticks: u8,
    combo_cancel_tick: Option<u8>,
    hitstop_ticks: u8,
    stagger_ticks: u8,
    post_stagger_immunity_ticks: u8,
    cooldown_ticks: u16,
    stamina_cost: u16,
    base_damage: u16,
    poise_damage: u16,
    conditional_bonus_damage: u16,
    conditional_poise_bonus: u16,
    reach_mm: u32,
    cos_half_permille: i16,
    rise_mm: u32,
    displacement_forward_mm: i32,
    displacement_lateral_mm: i32,
    displacement_vertical_mm: i32,
    catalyst_effect: CatalystEffect,
}

struct DeliverySpec {
    startup: i32,
    active: i32,
    recovery: i32,
    stamina: i32,
    base_damage: i32,
    poise: i32,
    stagger: i32,
    hitstop: i32,
    reach_mm: i32,
    cos_half_permille: i16,
    rise_mm: i32,
}

struct FootworkMod {
    d_startup: i32,
    d_recovery: i32,
    d_stamina: i32,
    d_damage: i32,
    d_poise: i32,
    d_reach_mm: i32,
    forward_mm: i32,
    lateral_mm: i32,
    vertical_mm: i32,
}

struct TriggerMod {
    d_startup: i32,
    d_recovery: i32,
    d_stamina: i32,
    cond_bonus_damage: u16,
    cond_poise_bonus: u16,
    extra_cooldown: u16,
}

struct CatalystMod {
    d_startup: i32,
    d_active: i32,
    d_recovery: i32,
    d_stamina: i32,
    d_damage: i32,
    d_poise: i32,
    d_stagger: i32,
    d_hitstop: i32,
    effect: CatalystEffect,
}

struct FollowUpMod {
    d_recovery: i32,
    d_stamina: i32,
    d_damage: i32,
    d_dodge_lock: i32,
    d_guard_lock: i32,
    combo_link: bool,
    extra_cooldown: u16,
    d_forward_mm: i32,
}

const fn delivery_spec(delivery: Delivery) -> DeliverySpec {
    match delivery {
        Delivery::Thrust => DeliverySpec {
            startup: 6,
            active: 3,
            recovery: 12,
            stamina: 75,
            base_damage: 13,
            poise: 10,
            stagger: 8,
            hitstop: 3,
            reach_mm: 2_800,
            cos_half_permille: 866,
            rise_mm: 500,
        },
        Delivery::WideCleave => DeliverySpec {
            startup: 12,
            active: 4,
            recovery: 18,
            stamina: 120,
            base_damage: 20,
            poise: 16,
            stagger: 12,
            hitstop: 4,
            reach_mm: 2_600,
            cos_half_permille: 500,
            rise_mm: 600,
        },
        Delivery::OverheadSmash => DeliverySpec {
            startup: 18,
            active: 4,
            recovery: 24,
            stamina: 165,
            base_damage: 28,
            poise: 24,
            stagger: 16,
            hitstop: 6,
            reach_mm: 2_400,
            cos_half_permille: 707,
            rise_mm: 900,
        },
        Delivery::SpinSweep => DeliverySpec {
            startup: 12,
            active: 6,
            recovery: 20,
            stamina: 150,
            base_damage: 18,
            poise: 14,
            stagger: 11,
            hitstop: 4,
            reach_mm: 2_500,
            cos_half_permille: -1_000,
            rise_mm: 500,
        },
        Delivery::ThrownCatalyst => DeliverySpec {
            startup: 12,
            active: 3,
            recovery: 16,
            stamina: 105,
            base_damage: 12,
            poise: 8,
            stagger: 7,
            hitstop: 2,
            reach_mm: 6_000,
            cos_half_permille: 866,
            rise_mm: 800,
        },
        Delivery::GuardPulse => DeliverySpec {
            startup: 6,
            active: 4,
            recovery: 16,
            stamina: 90,
            base_damage: 8,
            poise: 18,
            stagger: 10,
            hitstop: 3,
            reach_mm: 1_800,
            cos_half_permille: 0,
            rise_mm: 600,
        },
        Delivery::FeintStep => DeliverySpec {
            startup: 6,
            active: 2,
            recovery: 10,
            stamina: 65,
            base_damage: 9,
            poise: 6,
            stagger: 6,
            hitstop: 2,
            reach_mm: 2_000,
            cos_half_permille: 707,
            rise_mm: 500,
        },
    }
}

const fn footwork_mod(footwork: Footwork) -> FootworkMod {
    match footwork {
        Footwork::Planted => FootworkMod {
            d_startup: 0,
            d_recovery: 0,
            d_stamina: 0,
            d_damage: 2,
            d_poise: 3,
            d_reach_mm: 0,
            forward_mm: 0,
            lateral_mm: 0,
            vertical_mm: 0,
        },
        Footwork::LungeStep => FootworkMod {
            d_startup: 0,
            d_recovery: 2,
            d_stamina: 25,
            d_damage: 1,
            d_poise: 1,
            d_reach_mm: 500,
            forward_mm: 1_200,
            lateral_mm: 0,
            vertical_mm: 0,
        },
        Footwork::Backstep => FootworkMod {
            d_startup: 0,
            d_recovery: 1,
            d_stamina: 20,
            d_damage: -1,
            d_poise: -1,
            d_reach_mm: -200,
            forward_mm: -1_000,
            lateral_mm: 0,
            vertical_mm: 0,
        },
        Footwork::SidestepArc => FootworkMod {
            d_startup: 0,
            d_recovery: 2,
            d_stamina: 25,
            d_damage: 0,
            d_poise: 0,
            d_reach_mm: 100,
            forward_mm: 300,
            lateral_mm: 900,
            vertical_mm: 0,
        },
        Footwork::VaultLeap => FootworkMod {
            d_startup: 6,
            d_recovery: 4,
            d_stamina: 45,
            d_damage: 2,
            d_poise: 2,
            d_reach_mm: 300,
            forward_mm: 1_000,
            lateral_mm: 0,
            vertical_mm: 900,
        },
        Footwork::GaleDash => FootworkMod {
            d_startup: -3,
            d_recovery: 3,
            d_stamina: 50,
            d_damage: -1,
            d_poise: 0,
            d_reach_mm: 600,
            forward_mm: 1_500,
            lateral_mm: 0,
            vertical_mm: 0,
        },
    }
}

const fn trigger_mod(trigger: Trigger) -> TriggerMod {
    match trigger {
        Trigger::Immediate => TriggerMod {
            d_startup: 0,
            d_recovery: 0,
            d_stamina: 0,
            cond_bonus_damage: 0,
            cond_poise_bonus: 0,
            extra_cooldown: 0,
        },
        Trigger::ChargeHold => TriggerMod {
            d_startup: 6,
            d_recovery: 2,
            d_stamina: 30,
            cond_bonus_damage: 10,
            cond_poise_bonus: 8,
            extra_cooldown: 6,
        },
        Trigger::ComboFinisher => TriggerMod {
            d_startup: 0,
            d_recovery: 4,
            d_stamina: 20,
            cond_bonus_damage: 8,
            cond_poise_bonus: 6,
            extra_cooldown: 6,
        },
        Trigger::OnParryCounter => TriggerMod {
            d_startup: -3,
            d_recovery: 2,
            d_stamina: 15,
            cond_bonus_damage: 12,
            cond_poise_bonus: 10,
            extra_cooldown: 12,
        },
        Trigger::OnDodgeCancel => TriggerMod {
            d_startup: -3,
            d_recovery: 2,
            d_stamina: 25,
            cond_bonus_damage: 9,
            cond_poise_bonus: 6,
            extra_cooldown: 9,
        },
        Trigger::AirborneDrop => TriggerMod {
            d_startup: 6,
            d_recovery: 4,
            d_stamina: 35,
            cond_bonus_damage: 11,
            cond_poise_bonus: 9,
            extra_cooldown: 12,
        },
    }
}

const fn catalyst_mod(catalyst: Catalyst) -> CatalystMod {
    match catalyst {
        Catalyst::None => CatalystMod {
            d_startup: 0,
            d_active: 0,
            d_recovery: 0,
            d_stamina: 0,
            d_damage: 0,
            d_poise: 0,
            d_stagger: 0,
            d_hitstop: 0,
            effect: CatalystEffect::None,
        },
        Catalyst::ArmorBreak => CatalystMod {
            d_startup: 3,
            d_active: 0,
            d_recovery: 2,
            d_stamina: 35,
            d_damage: 2,
            d_poise: 8,
            d_stagger: 2,
            d_hitstop: 1,
            effect: CatalystEffect::ArmorShred {
                reduction_permille: 250,
                duration_ticks: 180,
            },
        },
        Catalyst::HeavyEdge => CatalystMod {
            d_startup: 6,
            d_active: 1,
            d_recovery: 4,
            d_stamina: 45,
            d_damage: 6,
            d_poise: 6,
            d_stagger: 3,
            d_hitstop: 2,
            effect: CatalystEffect::HeavyEdge {
                guard_chip_permille: 350,
            },
        },
        Catalyst::EmberCoat => CatalystMod {
            d_startup: 0,
            d_active: 1,
            d_recovery: 2,
            d_stamina: 35,
            d_damage: 3,
            d_poise: 1,
            d_stagger: 0,
            d_hitstop: 0,
            effect: CatalystEffect::Burn {
                tick_damage: 2,
                pulses: 3,
                interval_ticks: 60,
            },
        },
        Catalyst::FrostMist => CatalystMod {
            d_startup: 0,
            d_active: 1,
            d_recovery: 2,
            d_stamina: 30,
            d_damage: 1,
            d_poise: 2,
            d_stagger: 1,
            d_hitstop: 0,
            effect: CatalystEffect::Chill {
                slow_permille: 200,
                duration_ticks: 180,
            },
        },
        Catalyst::TonicSplash => CatalystMod {
            d_startup: 3,
            d_active: 1,
            d_recovery: 2,
            d_stamina: 40,
            d_damage: -2,
            d_poise: -2,
            d_stagger: -1,
            d_hitstop: -1,
            effect: CatalystEffect::TonicMist {
                heal_hp: 6,
                stamina_restore: 30,
            },
        },
        Catalyst::MomentumCarry => CatalystMod {
            d_startup: 0,
            d_active: 1,
            d_recovery: 0,
            d_stamina: 25,
            d_damage: 2,
            d_poise: 4,
            d_stagger: 1,
            d_hitstop: 1,
            effect: CatalystEffect::Momentum {
                extra_forward_mm: 400,
                next_startup_bonus_ticks: 2,
            },
        },
        Catalyst::WindPush => CatalystMod {
            d_startup: 0,
            d_active: 1,
            d_recovery: 1,
            d_stamina: 30,
            d_damage: 0,
            d_poise: 5,
            d_stagger: 2,
            d_hitstop: 0,
            effect: CatalystEffect::Knockback { push_mm: 1_200 },
        },
        Catalyst::CalmFocus => CatalystMod {
            d_startup: 0,
            d_active: 0,
            d_recovery: -2,
            d_stamina: -15,
            d_damage: -1,
            d_poise: 2,
            d_stagger: 0,
            d_hitstop: 0,
            effect: CatalystEffect::Focus {
                guard_stability_permille: 200,
                duration_ticks: 120,
            },
        },
        Catalyst::SilkRibbonSnare => CatalystMod {
            d_startup: 3,
            d_active: 2,
            d_recovery: 2,
            d_stamina: 35,
            d_damage: 0,
            d_poise: 3,
            d_stagger: 2,
            d_hitstop: 0,
            effect: CatalystEffect::Snare {
                root_ticks: 18,
                pull_mm: 600,
            },
        },
        Catalyst::GroundingWard => CatalystMod {
            d_startup: 3,
            d_active: 1,
            d_recovery: 2,
            d_stamina: 35,
            d_damage: -1,
            d_poise: 6,
            d_stagger: 1,
            d_hitstop: 0,
            effect: CatalystEffect::Ward {
                poise_shield: 12,
                duration_ticks: 150,
            },
        },
        Catalyst::SparkFlash => CatalystMod {
            d_startup: 0,
            d_active: 0,
            d_recovery: 1,
            d_stamina: 35,
            d_damage: 2,
            d_poise: 4,
            d_stagger: 2,
            d_hitstop: 1,
            effect: CatalystEffect::Flash {
                dazzle_ticks: 30,
                radius_mm: 2_000,
            },
        },
    }
}

const fn follow_up_mod(follow_up: FollowUp) -> FollowUpMod {
    match follow_up {
        FollowUp::None => FollowUpMod {
            d_recovery: 0,
            d_stamina: 0,
            d_damage: 0,
            d_dodge_lock: 0,
            d_guard_lock: 0,
            combo_link: false,
            extra_cooldown: 0,
            d_forward_mm: 0,
        },
        FollowUp::ComboLink => FollowUpMod {
            d_recovery: -2,
            d_stamina: 20,
            d_damage: -1,
            d_dodge_lock: 0,
            d_guard_lock: 2,
            combo_link: true,
            extra_cooldown: 0,
            d_forward_mm: 150,
        },
        FollowUp::GuardFlow => FollowUpMod {
            d_recovery: 2,
            d_stamina: 25,
            d_damage: 0,
            d_dodge_lock: 2,
            d_guard_lock: -4,
            combo_link: false,
            extra_cooldown: 4,
            d_forward_mm: 0,
        },
        FollowUp::QuickStepOut => FollowUpMod {
            d_recovery: 1,
            d_stamina: 30,
            d_damage: -1,
            d_dodge_lock: -3,
            d_guard_lock: 2,
            combo_link: false,
            extra_cooldown: 6,
            d_forward_mm: -400,
        },
    }
}

const fn min_punish_for_damage(base_damage: u16) -> u8 {
    if base_damage <= LIGHT_DAMAGE_THRESHOLD {
        MIN_LIGHT_PUNISH_TICKS
    } else {
        MIN_HEAVY_PUNISH_TICKS
    }
}

const fn max_damage_for_cycle(cycle_ticks: u16) -> u16 {
    let cap = (MAX_DPS_PERMILLE * (cycle_ticks as u64)) / ((TICKS_PER_SECOND as u64) * PERMILLE);
    // Even u16::MAX ticks at 38 damage/s and 60 Hz fit in u16.
    cap as u16
}

const fn max_damage_for_stamina(stamina_cost: u16) -> u16 {
    let cap = (MAX_DAMAGE_PER_100_STAMINA * (stamina_cost as u64)) / STAMINA_EFFICIENCY_SCALE;
    if cap > MAX_BASE_DAMAGE as u64 {
        MAX_BASE_DAMAGE
    } else {
        cap as u16
    }
}

const fn clamp_i32(val: i32, lo: i32, hi: i32) -> i32 {
    if val < lo {
        lo
    } else if val > hi {
        hi
    } else {
        val
    }
}

const fn min_u16(a: u16, b: u16) -> u16 {
    if a < b { a } else { b }
}

const fn compile_core_stats(
    delivery: Delivery,
    footwork: Footwork,
    trigger: Trigger,
    catalyst: Catalyst,
    follow_up: FollowUp,
    immediate_base_cap: u16,
) -> CoreStats {
    let d = delivery_spec(delivery);
    let f = footwork_mod(footwork);
    let t = trigger_mod(trigger);
    let c = catalyst_mod(catalyst);
    let u = follow_up_mod(follow_up);

    let startup_ticks = clamp_i32(
        d.startup + f.d_startup + t.d_startup + c.d_startup,
        MIN_STARTUP_TICKS as i32,
        MAX_STARTUP_TICKS as i32,
    ) as u8;
    let active_ticks = clamp_i32(
        d.active + c.d_active,
        MIN_ACTIVE_TICKS as i32,
        MAX_ACTIVE_TICKS as i32,
    ) as u8;
    let recovery_ticks = clamp_i32(
        d.recovery + f.d_recovery + t.d_recovery + c.d_recovery + u.d_recovery,
        MIN_RECOVERY_TICKS as i32,
        MAX_RECOVERY_TICKS as i32,
    ) as u8;

    let stamina_cost = clamp_i32(
        d.stamina + f.d_stamina + t.d_stamina + c.d_stamina + u.d_stamina,
        MIN_STAMINA_COST as i32,
        MAX_STAMINA_COST as i32,
    ) as u16;

    // Raw unconditional damage depends strictly on non-trigger slots.
    let raw_damage = clamp_i32(
        d.base_damage + f.d_damage + c.d_damage + u.d_damage,
        0,
        MAX_BASE_DAMAGE as i32,
    ) as u16;

    let total_frame_ticks =
        (startup_ticks as u16) + (active_ticks as u16) + (recovery_ticks as u16);

    // First-pass base damage bound before cancel-window computation.
    let stam_cap = max_damage_for_stamina(stamina_cost);
    let full_dps_cap = max_damage_for_cycle(total_frame_ticks);
    let preliminary_damage = min_u16(
        min_u16(raw_damage, immediate_base_cap),
        min_u16(stam_cap, full_dps_cap),
    );

    let prelim_punish = min_punish_for_damage(preliminary_damage);
    let base_dodge_lock = if preliminary_damage <= LIGHT_DAMAGE_THRESHOLD {
        let half = (recovery_ticks / 2) as i32;
        if half < prelim_punish as i32 {
            prelim_punish as i32
        } else {
            half
        }
    } else {
        let two_thirds = ((recovery_ticks as i32) * 2) / 3;
        if two_thirds < prelim_punish as i32 {
            prelim_punish as i32
        } else {
            two_thirds
        }
    };

    let dodge_cancel_lock_ticks = clamp_i32(
        base_dodge_lock + u.d_dodge_lock,
        prelim_punish as i32,
        recovery_ticks as i32,
    ) as u8;

    let guard_cancel_lock_ticks = clamp_i32(
        base_dodge_lock + u.d_guard_lock,
        prelim_punish as i32,
        recovery_ticks as i32,
    ) as u8;

    let combo_cancel_tick = if u.combo_link {
        Some(clamp_i32(
            (recovery_ticks as i32) - 3,
            prelim_punish as i32,
            recovery_ticks as i32,
        ) as u8)
    } else {
        None
    };

    // Enforce the DPS cap against the shortest possible chain cycle (including ComboLink).
    let chain_recovery = match combo_cancel_tick {
        Some(tick) => tick,
        None => recovery_ticks,
    };
    let min_chain_ticks = (startup_ticks as u16) + (active_ticks as u16) + (chain_recovery as u16);
    let chain_dps_cap = max_damage_for_cycle(min_chain_ticks);
    // Catalyst damage is already in preliminary_damage. Preserve saved
    // swing stats and pay trigger damage only from the remaining budget.
    let base_damage = min_u16(preliminary_damage, chain_dps_cap);

    // Note: base_damage <= preliminary_damage, so min_punish_for_damage(base_damage) <= prelim_punish,
    // preserving dodge_cancel_lock_ticks >= min_punish_for_damage(base_damage).
    let weight = if base_damage <= LIGHT_DAMAGE_THRESHOLD {
        SkillWeight::Light
    } else {
        SkillWeight::Heavy
    };

    let poise_damage =
        clamp_i32(d.poise + f.d_poise + c.d_poise, 0, MAX_POISE_DAMAGE as i32) as u16;

    let (conditional_bonus_damage, conditional_poise_bonus) = if trigger.is_conditional() {
        let dmg_bonus = if base_damage > 0 {
            min_u16(
                chain_dps_cap - base_damage,
                min_u16(t.cond_bonus_damage, MAX_CONDITIONAL_BONUS_DAMAGE),
            )
        } else {
            0
        };
        let poise_bonus = min_u16(t.cond_poise_bonus, MAX_CONDITIONAL_POISE_BONUS);
        (dmg_bonus, poise_bonus)
    } else {
        (0, 0)
    };

    let post_stagger_immunity_ticks = if matches!(weight, SkillWeight::Heavy) {
        HEAVY_POST_STAGGER_IMMUNITY_TICKS
    } else {
        MIN_POST_STAGGER_IMMUNITY_TICKS
    };

    let raw_cooldown = total_frame_ticks + t.extra_cooldown + u.extra_cooldown;
    let cooldown_ticks = if raw_cooldown > MAX_SKILL_COOLDOWN_TICKS {
        MAX_SKILL_COOLDOWN_TICKS
    } else if raw_cooldown < total_frame_ticks {
        total_frame_ticks
    } else {
        raw_cooldown
    };

    // Guarantee stagger_ticks + post_stagger_immunity_ticks <= cooldown_ticks
    // (hence strictly stagger_ticks < cooldown_ticks with a mandatory escape gap).
    let max_stagger_by_cooldown = cooldown_ticks.saturating_sub(post_stagger_immunity_ticks as u16);
    let max_legal_stagger = if max_stagger_by_cooldown > MAX_STAGGER_TICKS as u16 {
        MAX_STAGGER_TICKS as i32
    } else {
        max_stagger_by_cooldown as i32
    };
    let stagger_ticks = clamp_i32(d.stagger + c.d_stagger, 0, max_legal_stagger) as u8;

    let hitstop_ticks = if base_damage == 0 && poise_damage == 0 {
        0
    } else {
        clamp_i32(d.hitstop + c.d_hitstop, 0, MAX_HITSTOP_TICKS as i32) as u8
    };

    let reach_mm = clamp_i32(d.reach_mm + f.d_reach_mm, MIN_REACH_MM, MAX_REACH_MM) as u32;
    let rise_mm = clamp_i32(d.rise_mm, MIN_RISE_MM, MAX_RISE_MM) as u32;

    CoreStats {
        weight,
        startup_ticks,
        active_ticks,
        recovery_ticks,
        dodge_cancel_lock_ticks,
        guard_cancel_lock_ticks,
        combo_cancel_tick,
        hitstop_ticks,
        stagger_ticks,
        post_stagger_immunity_ticks,
        cooldown_ticks,
        stamina_cost,
        base_damage,
        poise_damage,
        conditional_bonus_damage,
        conditional_poise_bonus,
        reach_mm,
        cos_half_permille: d.cos_half_permille,
        rise_mm,
        displacement_forward_mm: f.forward_mm + u.d_forward_mm,
        displacement_lateral_mm: f.lateral_mm,
        displacement_vertical_mm: f.vertical_mm,
        catalyst_effect: c.effect,
    }
}

fn valid_skill_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_SKILL_NAME_BYTES {
        return false;
    }
    if bytes.first() == Some(&b' ') || bytes.last() == Some(&b' ') {
        return false;
    }
    let mut has_alnum = false;
    for &b in bytes {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => has_alnum = true,
            b'_' | b'-' | b' ' => {}
            _ => return false,
        }
    }
    has_alnum
}

fn hash_recipe_fields(hasher: &mut blake3::Hasher, recipe: &SkillRecipe) {
    hasher.update(&recipe.schema.to_le_bytes());
    hasher.update(&(recipe.name.len() as u32).to_le_bytes());
    hasher.update(recipe.name.as_bytes());
    hasher.update(&[
        recipe.delivery.tag(),
        recipe.footwork.tag(),
        recipe.trigger.tag(),
        recipe.catalyst.tag(),
        recipe.follow_up.tag(),
    ]);
}

fn write_recipe_binary(out: &mut Vec<u8>, recipe: &SkillRecipe) {
    out.extend_from_slice(&recipe.schema.to_le_bytes());
    out.push(recipe.name.len() as u8);
    out.extend_from_slice(recipe.name.as_bytes());
    out.push(recipe.delivery.tag());
    out.push(recipe.footwork.tag());
    out.push(recipe.trigger.tag());
    out.push(recipe.catalyst.tag());
    out.push(recipe.follow_up.tag());
}

fn read_recipe_binary(reader: &mut ByteReader<'_>) -> Result<SkillRecipe, ForgeError> {
    let schema = reader.read_u16()?;
    if schema != SKILL_RECIPE_SCHEMA {
        return Err(ForgeError::UnsupportedSchema(schema));
    }
    let name_len = usize::from(reader.read_u8()?);
    if name_len == 0 || name_len > MAX_SKILL_NAME_BYTES {
        return Err(ForgeError::InvalidName);
    }
    let name_bytes = reader.read_slice(name_len)?;
    let name = std::str::from_utf8(name_bytes)
        .map_err(|_| ForgeError::InvalidName)?
        .to_owned();
    let delivery =
        Delivery::from_tag(reader.read_u8()?).ok_or(ForgeError::InvalidCanonicalEncoding)?;
    let footwork =
        Footwork::from_tag(reader.read_u8()?).ok_or(ForgeError::InvalidCanonicalEncoding)?;
    let trigger =
        Trigger::from_tag(reader.read_u8()?).ok_or(ForgeError::InvalidCanonicalEncoding)?;
    let catalyst =
        Catalyst::from_tag(reader.read_u8()?).ok_or(ForgeError::InvalidCanonicalEncoding)?;
    let follow_up =
        FollowUp::from_tag(reader.read_u8()?).ok_or(ForgeError::InvalidCanonicalEncoding)?;
    Ok(SkillRecipe {
        schema,
        name,
        delivery,
        footwork,
        trigger,
        catalyst,
        follow_up,
    })
}

struct ByteReader<'a> {
    rest: &'a [u8],
}

impl<'a> ByteReader<'a> {
    const fn new(rest: &'a [u8]) -> Self {
        Self { rest }
    }

    const fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], ForgeError> {
        let Some((head, tail)) = self.rest.split_at_checked(len) else {
            return Err(ForgeError::InvalidCanonicalEncoding);
        };
        self.rest = tail;
        Ok(head)
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], ForgeError> {
        let slice = self.read_slice(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        Ok(out)
    }

    fn read_u8(&mut self) -> Result<u8, ForgeError> {
        Ok(self.read_array::<1>()?[0])
    }

    fn read_u16(&mut self) -> Result<u16, ForgeError> {
        Ok(u16::from_le_bytes(self.read_array::<2>()?))
    }

    fn read_i32(&mut self) -> Result<i32, ForgeError> {
        Ok(i32::from_le_bytes(self.read_array::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, ForgeError> {
        Ok(u64::from_le_bytes(self.read_array::<8>()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin_rules_digest;
    use proptest::prelude::*;
    use std::collections::BTreeSet;

    #[test]
    fn contrasting_pairs_trade_raw_damage_against_efficiency_both_ways() {
        let reg = RulesRegistry::builtin();
        // Damage per stamina recomputed from the compiler's own numbers.
        let ratio = |s: &CompiledSkill| f64::from(s.base_damage) / f64::from(s.stamina_cost);
        let mut distinct = BTreeSet::new();
        let (mut legal, mut paired) = (0, 0);
        for delivery in Delivery::ALL {
            for footwork in Footwork::ALL {
                for trigger in Trigger::ALL {
                    for catalyst in Catalyst::ALL {
                        for follow_up in FollowUp::ALL {
                            let anchor = SkillRecipe::from_slots(
                                delivery, footwork, trigger, catalyst, follow_up,
                            );
                            let Ok(compiled) = compile_skill(&anchor, reg) else {
                                assert!(contrasting_efficiency_pair(&anchor, reg).is_err());
                                continue;
                            };
                            legal += 1;
                            let Some(pair) = contrasting_efficiency_pair(&anchor, reg).unwrap()
                            else {
                                continue;
                            };
                            paired += 1;
                            assert_eq!(pair.cases[0], compiled);
                            for shown in [pair, pair.reversed()] {
                                for case in shown.cases {
                                    let recipe = SkillRecipe::from_slots(
                                        case.delivery,
                                        case.footwork,
                                        case.trigger,
                                        case.catalyst,
                                        case.follow_up,
                                    );
                                    assert_eq!(compile_skill(&recipe, reg), Ok(case));
                                }
                                let winner = shown.more_efficient();
                                let (win, lose) = (shown.cases[winner], shown.cases[1 - winner]);
                                assert!(lose.base_damage > win.base_damage, "{shown:?}");
                                assert!(ratio(&win) > ratio(&lose), "{shown:?}");
                                assert!(win.base_efficiency() > lose.base_efficiency());
                            }
                            assert_eq!(pair.reversed().reversed(), pair);
                            assert_eq!(pair.reversed().more_efficient(), 1 - pair.more_efficient());
                            distinct.insert(pair.cases.map(|case| case.recipe_digest));
                        }
                    }
                }
            }
        }
        assert!(distinct.len() >= 6, "{}", distinct.len());
        println!(
            "legal {legal}, paired {paired}, distinct {}",
            distinct.len()
        );
    }

    #[test]
    fn efficiency_ratio_compares_exactly() {
        let of = |damage, stamina| EfficiencyRatio { damage, stamina };
        assert_eq!(of(12, 100), of(24, 200));
        assert!(of(36, 359) > of(36, 360));
        assert!(of(35, 350) < of(36, 359));
    }

    #[test]
    fn exhaustive_all_12096_combinations_satisfy_every_cap_and_invariant() {
        let reg = RulesRegistry::builtin();
        assert_eq!(Delivery::ALL.len(), 7);
        assert_eq!(Footwork::ALL.len(), 6);
        assert_eq!(Trigger::ALL.len(), 6);
        assert_eq!(Catalyst::ALL.len(), 12);
        assert_eq!(FollowUp::ALL.len(), 4);

        let mut total = 0usize;
        let mut compiled_count = 0usize;
        let mut recursive_rejected = 0usize;
        let mut light_count = 0usize;
        let mut heavy_count = 0usize;

        for &delivery in &Delivery::ALL {
            for &footwork in &Footwork::ALL {
                for &catalyst in &Catalyst::ALL {
                    for &follow_up in &FollowUp::ALL {
                        let imm_recipe = SkillRecipe::from_slots(
                            delivery,
                            footwork,
                            Trigger::Immediate,
                            catalyst,
                            follow_up,
                        );
                        let imm = compile_skill(&imm_recipe, reg)
                            .expect("Immediate trigger combinations must always compile");

                        for &trigger in &Trigger::ALL {
                            total += 1;
                            let recipe = SkillRecipe::from_slots(
                                delivery, footwork, trigger, catalyst, follow_up,
                            );
                            let res_a = compile_skill(&recipe, reg);
                            let res_b = compile_skill(&recipe, reg);
                            assert_eq!(res_a, res_b, "compilation must be deterministic");

                            match res_a {
                                Err(ForgeError::RecursiveTrigger(kind)) => {
                                    assert_eq!(
                                        detect_recursive_trigger(delivery, trigger, follow_up),
                                        Some(kind)
                                    );
                                    recursive_rejected += 1;
                                }
                                Err(other) => {
                                    panic!("unexpected compile error for {recipe:?}: {other:?}");
                                }
                                Ok(c) => {
                                    compiled_count += 1;
                                    assert!(c.is_valid(), "compiled skill failed is_valid: {c:?}");
                                    assert!(
                                        (MIN_STARTUP_TICKS..=MAX_STARTUP_TICKS)
                                            .contains(&c.startup_ticks)
                                    );
                                    assert!(
                                        (MIN_ACTIVE_TICKS..=MAX_ACTIVE_TICKS)
                                            .contains(&c.active_ticks)
                                    );
                                    assert!(
                                        (MIN_RECOVERY_TICKS..=MAX_RECOVERY_TICKS)
                                            .contains(&c.recovery_ticks)
                                    );
                                    assert!(
                                        (MIN_STAMINA_COST..=MAX_STAMINA_COST)
                                            .contains(&c.stamina_cost)
                                    );
                                    assert!(c.base_damage <= MAX_BASE_DAMAGE);
                                    assert!(!c.allow_recursive_trigger);

                                    // Locked dodge-cancel punish window.
                                    if c.base_damage <= LIGHT_DAMAGE_THRESHOLD {
                                        light_count += 1;
                                        assert_eq!(c.weight, SkillWeight::Light);
                                        assert!(
                                            c.dodge_cancel_lock_ticks >= MIN_LIGHT_PUNISH_TICKS
                                        );
                                        assert!(
                                            c.guard_cancel_lock_ticks >= MIN_LIGHT_PUNISH_TICKS
                                        );
                                    } else {
                                        heavy_count += 1;
                                        assert_eq!(c.weight, SkillWeight::Heavy);
                                        assert!(
                                            c.dodge_cancel_lock_ticks >= MIN_HEAVY_PUNISH_TICKS
                                        );
                                        assert!(
                                            c.guard_cancel_lock_ticks >= MIN_HEAVY_PUNISH_TICKS
                                        );
                                    }
                                    assert!(c.dodge_cancel_lock_ticks <= c.recovery_ticks);
                                    assert!(c.guard_cancel_lock_ticks <= c.recovery_ticks);
                                    if let Some(cc) = c.combo_cancel_tick {
                                        assert!(cc >= c.min_punish_window_ticks());
                                        assert!(cc <= c.recovery_ticks);
                                    }

                                    // Zero-float exact cross-multiplied DPS cap on min chain, full frame, and cooldown.
                                    let dmg = u64::from(c.base_damage)
                                        + u64::from(c.conditional_bonus_damage);
                                    for cycle in [
                                        c.min_chain_ticks(),
                                        c.total_frame_ticks(),
                                        c.cooldown_ticks,
                                    ] {
                                        assert!(
                                            dmg * u64::from(TICKS_PER_SECOND) * PERMILLE
                                                <= MAX_DPS_PERMILLE * u64::from(cycle),
                                            "DPS cap violated for {recipe:?}: {c:?}"
                                        );
                                    }

                                    // Zero-float exact cross-multiplied stamina-efficiency cap.
                                    assert!(
                                        u64::from(c.base_damage) * STAMINA_EFFICIENCY_SCALE
                                            <= MAX_DAMAGE_PER_100_STAMINA
                                                * u64::from(c.stamina_cost),
                                        "stamina cap violated for {recipe:?}: {c:?}"
                                    );

                                    // Zero infinite stunlock: strict stagger < cooldown + mandatory immunity gap.
                                    assert!(u16::from(c.stagger_ticks) < c.cooldown_ticks);
                                    assert!(
                                        c.post_stagger_immunity_ticks
                                            >= MIN_POST_STAGGER_IMMUNITY_TICKS
                                    );
                                    assert!(
                                        u16::from(c.stagger_ticks)
                                            + u16::from(c.post_stagger_immunity_ticks)
                                            <= c.cooldown_ticks
                                    );

                                    // Catalyst safety invariants: no net-positive stamina or infinite root.
                                    match c.catalyst_effect {
                                        CatalystEffect::TonicMist {
                                            stamina_restore, ..
                                        } => {
                                            assert!(stamina_restore < c.stamina_cost);
                                        }
                                        CatalystEffect::Snare { root_ticks, .. } => {
                                            assert!(u16::from(root_ticks) < c.cooldown_ticks);
                                        }
                                        _ => {}
                                    }

                                    // Execution-paid complexity dividend: conditional triggers never pad base_damage.
                                    if trigger.is_conditional() {
                                        assert!(
                                            c.base_damage <= imm.base_damage,
                                            "conditional trigger padded base_damage: {c:?} vs {imm:?}"
                                        );
                                        if c.base_damage > 0 {
                                            let room = max_damage_for_cycle(c.min_chain_ticks())
                                                - c.base_damage;
                                            assert_eq!(
                                                c.conditional_bonus_damage,
                                                room.min(trigger_mod(trigger).cond_bonus_damage)
                                                    .min(MAX_CONDITIONAL_BONUS_DAMAGE)
                                            );
                                        }
                                        assert!(c.conditional_poise_bonus > 0);
                                    } else {
                                        assert_eq!(c.conditional_bonus_damage, 0);
                                        assert_eq!(c.conditional_poise_bonus, 0);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        assert_eq!(total, 12_096);
        assert_eq!(recursive_rejected, 1_944);
        assert_eq!(compiled_count, 10_152);
        assert!(light_count > 0 && heavy_count > 0);
    }

    #[test]
    fn triggered_damage_respects_exact_chain_budget() {
        assert_eq!(max_damage_for_cycle(0), 0);
        assert_eq!(max_damage_for_cycle(59), 37);
        assert_eq!(max_damage_for_cycle(60), 38);
        assert_eq!(max_damage_for_cycle(u16::MAX), 41505);
        let mut skill = compile_signature_bladesmith_crescent(RulesRegistry::builtin()).unwrap();
        let cap = max_damage_for_cycle(skill.min_chain_ticks());
        skill.conditional_bonus_damage = cap - skill.base_damage + 1;
        assert!(!skill.is_valid());
        skill.base_damage = u16::MAX;
        skill.conditional_bonus_damage = u16::MAX;
        assert!(!skill.is_valid());
    }

    #[test]
    fn signature_bladesmith_crescent_compiles_and_matches_bladesmith_identity() {
        let reg = RulesRegistry::builtin();
        let recipe = signature_bladesmith_crescent();
        let compiled = compile_skill(&recipe, reg).unwrap();
        assert_eq!(
            compiled,
            compile_signature_bladesmith_crescent(reg).unwrap()
        );
        assert!(compiled.is_valid());
        assert_eq!(compiled.weight, SkillWeight::Heavy);
        assert_eq!(compiled.startup_ticks % RHYTHMIC_SUBDIVISION_TICKS, 0);
        assert_eq!(
            compiled.required_discipline,
            Some(DisciplineRequirement {
                discipline: DISCIPLINE_SMITHING,
                min_level: 2,
            })
        );
        assert!(compiled.dodge_cancel_lock_ticks >= MIN_HEAVY_PUNISH_TICKS);
        assert!(compiled.conditional_bonus_damage > 0);
        assert!(compiled.conditional_poise_bonus > 0);
        assert_eq!(compiled.rules_digest, builtin_rules_digest());

        let scroll = TechniqueScroll::inscribe(recipe.clone(), Maker::Actor(0), 600, reg).unwrap();
        assert_eq!(scroll.validate(reg), Ok(compiled));
        let json = scroll.to_json().unwrap();
        let json_str = std::str::from_utf8(&json).unwrap();
        assert!(json_str.contains(&crate::rules_digest_hex(&builtin_rules_digest())));
        let decoded = TechniqueScroll::from_json(&json).unwrap();
        assert_eq!(decoded, scroll);
        assert_eq!(decoded.validate(reg), Ok(compiled));
    }

    #[test]
    fn every_catalyst_maps_to_registered_discipline_and_rejects_missing() {
        let reg = RulesRegistry::builtin();
        let mut covered_disciplines = BTreeSet::new();
        for &cat in &Catalyst::ALL {
            match cat.unlocking_discipline() {
                None => assert_eq!(cat, Catalyst::None),
                Some(disc) => {
                    let def = reg
                        .discipline(disc)
                        .expect("every catalyst discipline must exist in MVP registry");
                    assert!(cat.min_discipline_level() >= 1);
                    assert!(cat.min_discipline_level() <= def.max_level);
                    covered_disciplines.insert(disc);
                }
            }
        }
        // All 5 MVP disciplines (including data-only Hairstyling) have at least one catalyst.
        assert_eq!(covered_disciplines.len(), 5);
        assert!(covered_disciplines.contains(&DISCIPLINE_HAIRSTYLING));

        // Removing Hairstyling (and its dependent primitive/class unlock) keeps the
        // registry valid and rejects SilkRibbonSnare cleanly.
        let mut trimmed = RulesRegistry::mvp();
        trimmed.disciplines.remove(&DISCIPLINE_HAIRSTYLING);
        trimmed
            .primitives
            .retain(|_, def| def.discipline != DISCIPLINE_HAIRSTYLING);
        for class in trimmed.classes.values_mut() {
            class
                .requirements
                .retain(|req| req.discipline != DISCIPLINE_HAIRSTYLING);
            class
                .unlocked_primitives
                .retain(|id| trimmed.primitives.contains_key(id));
        }
        trimmed.validate().unwrap();
        let snare = SkillRecipe::from_slots(
            Delivery::WideCleave,
            Footwork::SidestepArc,
            Trigger::Immediate,
            Catalyst::SilkRibbonSnare,
            FollowUp::None,
        );
        assert_eq!(
            compile_skill(&snare, &trimmed),
            Err(ForgeError::UnknownDiscipline(DISCIPLINE_HAIRSTYLING))
        );

        // Lowering Smithing max_level below 2 (and aligning Bladesmith's requirement
        // so the registry remains valid) rejects HeavyEdge cleanly.
        let mut low_smith = RulesRegistry::mvp();
        let smith = low_smith.disciplines.get_mut(&DISCIPLINE_SMITHING).unwrap();
        smith.max_level = 1;
        smith.level_xp = vec![2];
        for class in low_smith.classes.values_mut() {
            for req in &mut class.requirements {
                if req.discipline == DISCIPLINE_SMITHING && req.min_level > 1 {
                    req.min_level = 1;
                }
            }
        }
        low_smith.validate().unwrap();
        assert_eq!(
            compile_skill(&signature_bladesmith_crescent(), &low_smith),
            Err(ForgeError::DisciplineLevelExceedsMax {
                discipline: DISCIPLINE_SMITHING,
                required: 2,
                max_level: 1,
            })
        );

        // Removing Combat (and pruning dependent primitives and class references so
        // the registry stays valid) rejects every skill cleanly.
        let mut no_combat = RulesRegistry::mvp();
        no_combat.disciplines.remove(&DISCIPLINE_COMBAT);
        no_combat
            .primitives
            .retain(|_, def| def.discipline != DISCIPLINE_COMBAT);
        for class in no_combat.classes.values_mut() {
            class
                .requirements
                .retain(|req| req.discipline != DISCIPLINE_COMBAT);
            class
                .unlocked_primitives
                .retain(|id| no_combat.primitives.contains_key(id));
        }
        no_combat.validate().unwrap();
        let basic = SkillRecipe::from_slots(
            Delivery::Thrust,
            Footwork::Planted,
            Trigger::Immediate,
            Catalyst::None,
            FollowUp::None,
        );
        assert_eq!(
            compile_skill(&basic, &no_combat),
            Err(ForgeError::UnknownDiscipline(DISCIPLINE_COMBAT))
        );
    }

    #[test]
    fn recursive_trigger_combinations_are_rejected_cleanly() {
        let reg = RulesRegistry::builtin();
        let cases = [
            (
                Delivery::GuardPulse,
                Trigger::OnParryCounter,
                FollowUp::None,
                RecursiveTriggerKind::ParryCounterGuardPulse,
            ),
            (
                Delivery::Thrust,
                Trigger::OnParryCounter,
                FollowUp::GuardFlow,
                RecursiveTriggerKind::ParryCounterGuardFlow,
            ),
            (
                Delivery::FeintStep,
                Trigger::OnDodgeCancel,
                FollowUp::None,
                RecursiveTriggerKind::DodgeCancelFeintStep,
            ),
            (
                Delivery::Thrust,
                Trigger::OnDodgeCancel,
                FollowUp::QuickStepOut,
                RecursiveTriggerKind::DodgeCancelQuickStepOut,
            ),
            (
                Delivery::WideCleave,
                Trigger::ComboFinisher,
                FollowUp::ComboLink,
                RecursiveTriggerKind::ComboFinisherSelfLink,
            ),
        ];
        for (delivery, trigger, follow_up, expected) in cases {
            let recipe = SkillRecipe::from_slots(
                delivery,
                Footwork::Planted,
                trigger,
                Catalyst::None,
                follow_up,
            );
            assert_eq!(
                compile_skill(&recipe, reg),
                Err(ForgeError::RecursiveTrigger(expected))
            );
            assert_eq!(
                TechniqueScroll::inscribe(recipe, Maker::Actor(1), 120, reg),
                Err(ForgeError::RecursiveTrigger(expected))
            );
        }
    }

    #[test]
    fn technique_scroll_validates_digest_version_and_rejects_tampering() {
        let reg = RulesRegistry::builtin();
        let resident_maker = Maker::Resident(LotId {
            region: RegionId {
                seed: 42,
                x: -3,
                z: 7,
            },
            slot: 2,
        });
        let scroll =
            TechniqueScroll::inscribe(signature_bladesmith_crescent(), resident_maker, 1_800, reg)
                .unwrap();
        assert!(scroll.validate(reg).is_ok());

        // Canonical binary round-trip preserves scroll and digest identically.
        let bin = scroll.to_canonical_bytes().unwrap();
        let back = TechniqueScroll::from_canonical_bytes(&bin).unwrap();
        assert_eq!(back, scroll);
        assert_eq!(back.scroll_digest(), scroll.scroll_digest());

        // Wrong scroll version rejected.
        let mut bad_ver = scroll.clone();
        bad_ver.version = 2;
        assert_eq!(
            bad_ver.validate(reg),
            Err(ForgeError::InvalidScrollVersion(2))
        );

        // Zero rules digest rejected.
        let mut zero_digest = scroll.clone();
        zero_digest.rules_digest = ZERO_RULES_DIGEST;
        assert_eq!(zero_digest.validate(reg), Err(ForgeError::ZeroRulesDigest));

        // Modified registry rules digest rejected.
        let mut alt_reg = RulesRegistry::mvp();
        alt_reg
            .primitives
            .get_mut(&crate::PRIMITIVE_LIGHT_STRIKE)
            .unwrap()
            .cooldown_ticks += 1;
        alt_reg.validate().unwrap();
        assert_eq!(
            scroll.validate(&alt_reg),
            Err(ForgeError::RulesDigestMismatch)
        );

        // Flipping one bit in rules_digest fails validation.
        let mut flipped = scroll.clone();
        flipped.rules_digest[0] ^= 0x01;
        assert_eq!(flipped.validate(reg), Err(ForgeError::RulesDigestMismatch));

        // Flipping one bit in scroll_digest fails validation and serialization.
        let mut bad_scroll_digest = scroll.clone();
        bad_scroll_digest.scroll_digest[0] ^= 0x01;
        assert_eq!(
            bad_scroll_digest.validate(reg),
            Err(ForgeError::ScrollDigestMismatch)
        );
        assert_eq!(
            bad_scroll_digest.to_json(),
            Err(ForgeError::ScrollDigestMismatch)
        );
        assert_eq!(
            bad_scroll_digest.to_canonical_bytes(),
            Err(ForgeError::ScrollDigestMismatch)
        );

        // Even if an attacker mutates a field and recomputes scroll_digest,
        // validate_with_digest rejects against the trusted expected digest.
        let trusted_digest = scroll.scroll_digest;
        assert!(scroll.validate_with_digest(reg, trusted_digest).is_ok());
        let mut resigned = scroll.clone();
        resigned.maker_id = Maker::Actor(99);
        resigned.scroll_digest = resigned.compute_scroll_digest();
        assert_eq!(
            resigned.validate_with_digest(reg, trusted_digest),
            Err(ForgeError::ScrollDigestMismatch)
        );
    }

    #[test]
    fn technique_scroll_rejects_every_persisted_field_mutation_in_json_and_binary() {
        let reg = RulesRegistry::builtin();
        let resident_maker = Maker::Resident(LotId {
            region: RegionId {
                seed: 42,
                x: -3,
                z: 7,
            },
            slot: 2,
        });
        let resident_scroll =
            TechniqueScroll::inscribe(signature_bladesmith_crescent(), resident_maker, 1_800, reg)
                .unwrap();
        let actor_scroll =
            TechniqueScroll::inscribe(signature_bladesmith_crescent(), Maker::Actor(7), 1_800, reg)
                .unwrap();

        // --- JSON mutations for every persisted field ---
        let assert_json_mutation_rejected =
            |base_scroll: &TechniqueScroll,
             expected_decode_err: ForgeError,
             expected_validate_err: ForgeError,
             mutate: &dyn Fn(&mut serde_json::Value)| {
                let mut val: serde_json::Value =
                    serde_json::from_slice(&base_scroll.to_json().unwrap()).unwrap();
                mutate(&mut val);
                let bytes = serde_json::to_vec(&val).unwrap();
                assert_eq!(TechniqueScroll::from_json(&bytes), Err(expected_decode_err));
                let raw: TechniqueScroll = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(raw.validate(reg), Err(expected_validate_err));
            };

        // 1. version
        assert_json_mutation_rejected(
            &resident_scroll,
            ForgeError::InvalidScrollVersion(2),
            ForgeError::InvalidScrollVersion(2),
            &|v| v["version"] = serde_json::json!(2),
        );
        // 2. recipe.schema
        assert_json_mutation_rejected(
            &resident_scroll,
            ForgeError::UnsupportedSchema(2),
            ForgeError::UnsupportedSchema(2),
            &|v| v["recipe"]["schema"] = serde_json::json!(2),
        );
        // 3. recipe.name (to another valid name)
        assert_json_mutation_rejected(
            &resident_scroll,
            ForgeError::ScrollDigestMismatch,
            ForgeError::ScrollDigestMismatch,
            &|v| v["recipe"]["name"] = serde_json::json!("other_valid_skill"),
        );
        // 4. recipe.delivery (to another valid Delivery)
        assert_json_mutation_rejected(
            &resident_scroll,
            ForgeError::ScrollDigestMismatch,
            ForgeError::ScrollDigestMismatch,
            &|v| v["recipe"]["delivery"] = serde_json::json!("Thrust"),
        );
        // 5. recipe.footwork (to another valid Footwork)
        assert_json_mutation_rejected(
            &resident_scroll,
            ForgeError::ScrollDigestMismatch,
            ForgeError::ScrollDigestMismatch,
            &|v| v["recipe"]["footwork"] = serde_json::json!("Planted"),
        );
        // 6. recipe.trigger (to another valid Trigger)
        assert_json_mutation_rejected(
            &resident_scroll,
            ForgeError::ScrollDigestMismatch,
            ForgeError::ScrollDigestMismatch,
            &|v| v["recipe"]["trigger"] = serde_json::json!("Immediate"),
        );
        // 7. recipe.catalyst (to another valid Catalyst)
        assert_json_mutation_rejected(
            &resident_scroll,
            ForgeError::ScrollDigestMismatch,
            ForgeError::ScrollDigestMismatch,
            &|v| v["recipe"]["catalyst"] = serde_json::json!("ArmorBreak"),
        );
        // 8. recipe.follow_up (to another valid FollowUp)
        assert_json_mutation_rejected(
            &resident_scroll,
            ForgeError::ScrollDigestMismatch,
            ForgeError::ScrollDigestMismatch,
            &|v| v["recipe"]["follow_up"] = serde_json::json!("None"),
        );
        // 9. maker_id: Actor slot
        assert_json_mutation_rejected(
            &actor_scroll,
            ForgeError::ScrollDigestMismatch,
            ForgeError::ScrollDigestMismatch,
            &|v| v["maker_id"] = serde_json::json!(8),
        );
        // 10. maker_id: Resident region.seed
        assert_json_mutation_rejected(
            &resident_scroll,
            ForgeError::ScrollDigestMismatch,
            ForgeError::ScrollDigestMismatch,
            &|v| v["maker_id"]["region"]["seed"] = serde_json::json!(43),
        );
        // 11. maker_id: Resident region.x
        assert_json_mutation_rejected(
            &resident_scroll,
            ForgeError::ScrollDigestMismatch,
            ForgeError::ScrollDigestMismatch,
            &|v| v["maker_id"]["region"]["x"] = serde_json::json!(-2),
        );
        // 12. maker_id: Resident region.z
        assert_json_mutation_rejected(
            &resident_scroll,
            ForgeError::ScrollDigestMismatch,
            ForgeError::ScrollDigestMismatch,
            &|v| v["maker_id"]["region"]["z"] = serde_json::json!(8),
        );
        // 13. maker_id: Resident slot
        assert_json_mutation_rejected(
            &resident_scroll,
            ForgeError::ScrollDigestMismatch,
            ForgeError::ScrollDigestMismatch,
            &|v| v["maker_id"]["slot"] = serde_json::json!(3),
        );
        // 14. maker_id: variant swap (Resident -> Actor and Actor -> Resident)
        assert_json_mutation_rejected(
            &resident_scroll,
            ForgeError::ScrollDigestMismatch,
            ForgeError::ScrollDigestMismatch,
            &|v| v["maker_id"] = serde_json::json!(0),
        );
        assert_json_mutation_rejected(
            &actor_scroll,
            ForgeError::ScrollDigestMismatch,
            ForgeError::ScrollDigestMismatch,
            &|v| {
                v["maker_id"] = serde_json::json!({
                    "region": { "seed": 42, "x": -3, "z": 7 },
                    "slot": 2
                });
            },
        );
        // 15. tick_inscribed
        assert_json_mutation_rejected(
            &resident_scroll,
            ForgeError::ScrollDigestMismatch,
            ForgeError::ScrollDigestMismatch,
            &|v| v["tick_inscribed"] = serde_json::json!(1_801),
        );
        // 16. rules_digest (non-zero flip and all-zero)
        let mut flipped_rules = resident_scroll.rules_digest;
        flipped_rules[0] ^= 0x01;
        let flipped_rules_hex = crate::rules_digest_hex(&flipped_rules);
        assert_json_mutation_rejected(
            &resident_scroll,
            ForgeError::ScrollDigestMismatch,
            ForgeError::RulesDigestMismatch,
            &|v| v["rules_digest"] = serde_json::json!(flipped_rules_hex),
        );
        let zero_hex = crate::rules_digest_hex(&ZERO_RULES_DIGEST);
        assert_json_mutation_rejected(
            &resident_scroll,
            ForgeError::ZeroRulesDigest,
            ForgeError::ZeroRulesDigest,
            &|v| v["rules_digest"] = serde_json::json!(zero_hex),
        );
        // 17. scroll_digest
        let mut flipped_scroll = resident_scroll.scroll_digest;
        flipped_scroll[31] ^= 0x80;
        let flipped_scroll_hex = crate::rules_digest_hex(&flipped_scroll);
        assert_json_mutation_rejected(
            &resident_scroll,
            ForgeError::ScrollDigestMismatch,
            ForgeError::ScrollDigestMismatch,
            &|v| v["scroll_digest"] = serde_json::json!(flipped_scroll_hex),
        );

        // --- Canonical binary mutations for every persisted field ---
        // Binary layout:
        // [0..4] magic, [4..6] version, [6..8] recipe.schema, [8] name_len,
        // [9..9+L] name, [9+L] delivery, [10+L] footwork, [11+L] trigger,
        // [12+L] catalyst, [13+L] follow_up, [14+L] maker_tag,
        // Actor: [15+L..23+L] slot, [23+L..31+L] tick, [31+L..63+L] rules_digest, [63+L..95+L] scroll_digest
        // Resident: [15+L..23+L] seed, [23+L..27+L] x, [27+L..31+L] z, [31+L] slot,
        //           [32+L..40+L] tick, [40+L..72+L] rules_digest, [72+L..104+L] scroll_digest
        let name_len = resident_scroll.recipe.name.len();
        let res_bin = resident_scroll.to_canonical_bytes().unwrap();
        let act_bin = actor_scroll.to_canonical_bytes().unwrap();
        assert_eq!(res_bin.len(), 104 + name_len);
        assert_eq!(act_bin.len(), 95 + name_len);

        let assert_bin_mutation =
            |base: &[u8], expected: ForgeError, mutate: &dyn Fn(&mut Vec<u8>)| {
                let mut mutated = base.to_vec();
                mutate(&mut mutated);
                assert_eq!(
                    TechniqueScroll::from_canonical_bytes(&mutated),
                    Err(expected)
                );
            };

        // 1. version
        assert_bin_mutation(&res_bin, ForgeError::InvalidScrollVersion(2), &|b| {
            b[4..6].copy_from_slice(&2u16.to_le_bytes());
        });
        // 2. recipe.schema
        assert_bin_mutation(&res_bin, ForgeError::UnsupportedSchema(2), &|b| {
            b[6..8].copy_from_slice(&2u16.to_le_bytes());
        });
        // 3. recipe.name (valid ASCII change)
        assert_bin_mutation(&res_bin, ForgeError::ScrollDigestMismatch, &|b| {
            b[9] = b'z';
        });
        // 4. recipe.delivery (WideCleave -> Thrust)
        assert_bin_mutation(&res_bin, ForgeError::ScrollDigestMismatch, &|b| {
            b[9 + name_len] = Delivery::Thrust.tag();
        });
        // 5. recipe.footwork (SidestepArc -> Planted)
        assert_bin_mutation(&res_bin, ForgeError::ScrollDigestMismatch, &|b| {
            b[10 + name_len] = Footwork::Planted.tag();
        });
        // 6. recipe.trigger (ChargeHold -> Immediate)
        assert_bin_mutation(&res_bin, ForgeError::ScrollDigestMismatch, &|b| {
            b[11 + name_len] = Trigger::Immediate.tag();
        });
        // 7. recipe.catalyst (HeavyEdge -> ArmorBreak)
        assert_bin_mutation(&res_bin, ForgeError::ScrollDigestMismatch, &|b| {
            b[12 + name_len] = Catalyst::ArmorBreak.tag();
        });
        // 8. recipe.follow_up (GuardFlow -> None)
        assert_bin_mutation(&res_bin, ForgeError::ScrollDigestMismatch, &|b| {
            b[13 + name_len] = FollowUp::None.tag();
        });
        // 9. maker_id: Actor slot
        assert_bin_mutation(&act_bin, ForgeError::ScrollDigestMismatch, &|b| {
            b[15 + name_len..23 + name_len].copy_from_slice(&8u64.to_le_bytes());
        });
        // 10. maker_id: Resident region.seed
        assert_bin_mutation(&res_bin, ForgeError::ScrollDigestMismatch, &|b| {
            b[15 + name_len..23 + name_len].copy_from_slice(&43u64.to_le_bytes());
        });
        // 11. maker_id: Resident region.x
        assert_bin_mutation(&res_bin, ForgeError::ScrollDigestMismatch, &|b| {
            b[23 + name_len..27 + name_len].copy_from_slice(&(-2i32).to_le_bytes());
        });
        // 12. maker_id: Resident region.z
        assert_bin_mutation(&res_bin, ForgeError::ScrollDigestMismatch, &|b| {
            b[27 + name_len..31 + name_len].copy_from_slice(&8i32.to_le_bytes());
        });
        // 13. maker_id: Resident slot
        assert_bin_mutation(&res_bin, ForgeError::ScrollDigestMismatch, &|b| {
            b[31 + name_len] = 3;
        });
        // 14. maker_id: variant swap (Actor payload wearing Resident's scroll_digest)
        let mut swapped_bin = act_bin[..63 + name_len].to_vec();
        swapped_bin.extend_from_slice(&resident_scroll.scroll_digest);
        assert_eq!(
            TechniqueScroll::from_canonical_bytes(&swapped_bin),
            Err(ForgeError::ScrollDigestMismatch)
        );
        // 15. tick_inscribed
        assert_bin_mutation(&res_bin, ForgeError::ScrollDigestMismatch, &|b| {
            b[32 + name_len..40 + name_len].copy_from_slice(&1_801u64.to_le_bytes());
        });
        // 16. rules_digest (single-bit flip and all-zero)
        assert_bin_mutation(&res_bin, ForgeError::ScrollDigestMismatch, &|b| {
            b[40 + name_len] ^= 0x01;
        });
        assert_bin_mutation(&res_bin, ForgeError::ZeroRulesDigest, &|b| {
            b[40 + name_len..72 + name_len].fill(0);
        });
        // 17. scroll_digest
        assert_bin_mutation(&res_bin, ForgeError::ScrollDigestMismatch, &|b| {
            b[103 + name_len] ^= 0x01;
        });
    }

    #[test]
    fn technique_scroll_rejects_unknown_json_fields_at_outer_and_nested_levels() {
        let reg = RulesRegistry::builtin();
        let resident_maker = Maker::Resident(LotId {
            region: RegionId {
                seed: 42,
                x: -3,
                z: 7,
            },
            slot: 2,
        });
        let scroll =
            TechniqueScroll::inscribe(signature_bladesmith_crescent(), resident_maker, 1_800, reg)
                .unwrap();
        let base_json = scroll.to_json().unwrap();
        assert_eq!(TechniqueScroll::from_json(&base_json).unwrap(), scroll);
        assert_eq!(
            serde_json::from_slice::<TechniqueScroll>(&base_json).unwrap(),
            scroll
        );

        let assert_unknown_rejected = |mutate: &dyn Fn(&mut serde_json::Value)| {
            let mut val: serde_json::Value = serde_json::from_slice(&base_json).unwrap();
            mutate(&mut val);
            let bytes = serde_json::to_vec(&val).unwrap();
            assert_eq!(
                TechniqueScroll::from_json(&bytes),
                Err(ForgeError::InvalidCanonicalEncoding)
            );
            assert!(serde_json::from_slice::<TechniqueScroll>(&bytes).is_err());
        };

        // Outer TechniqueScroll level
        assert_unknown_rejected(&|v| {
            v.as_object_mut()
                .unwrap()
                .insert("extra".into(), serde_json::json!(1));
        });
        // Nested SkillRecipe level
        assert_unknown_rejected(&|v| {
            v["recipe"]
                .as_object_mut()
                .unwrap()
                .insert("extra".into(), serde_json::json!(true));
        });
        // Nested Resident LotId level
        assert_unknown_rejected(&|v| {
            v["maker_id"]
                .as_object_mut()
                .unwrap()
                .insert("extra".into(), serde_json::json!("unexpected"));
        });
        // Deeply nested Resident RegionId level
        assert_unknown_rejected(&|v| {
            v["maker_id"]["region"]
                .as_object_mut()
                .unwrap()
                .insert("extra".into(), serde_json::json!(99));
        });
    }

    #[test]
    fn malformed_recipes_and_scrolls_are_rejected() {
        let reg = RulesRegistry::builtin();

        let mut bad_schema = signature_bladesmith_crescent();
        bad_schema.schema = 99;
        assert_eq!(
            compile_skill(&bad_schema, reg),
            Err(ForgeError::UnsupportedSchema(99))
        );

        for bad_name in [
            "",
            "   ",
            " leading",
            "trailing ",
            "bad\nname",
            "bad\0name",
            "---",
            &"a".repeat(MAX_SKILL_NAME_BYTES + 1),
        ] {
            let mut r = signature_bladesmith_crescent();
            r.name = bad_name.to_owned();
            assert_eq!(compile_skill(&r, reg), Err(ForgeError::InvalidName));
            assert_eq!(r.to_json(), Err(ForgeError::InvalidName));
            assert_eq!(r.to_canonical_bytes(), Err(ForgeError::InvalidName));
        }

        // Unknown JSON fields rejected via deny_unknown_fields.
        let unknown_field = br#"{"schema":1,"name":"ok","delivery":"Thrust","footwork":"Planted","trigger":"Immediate","catalyst":"None","follow_up":"None","extra":true}"#;
        assert!(SkillRecipe::from_json(unknown_field).is_err());

        // Oversized JSON rejected before parsing.
        let oversized = vec![b' '; MAX_RECIPE_JSON_BYTES + 1];
        assert_eq!(
            SkillRecipe::from_json(&oversized),
            Err(ForgeError::InvalidCanonicalEncoding)
        );

        // Trailing bytes and invalid enum tags in canonical binary rejected.
        let mut bin = signature_bladesmith_crescent()
            .to_canonical_bytes()
            .unwrap();
        bin.push(0);
        assert_eq!(
            SkillRecipe::from_canonical_bytes(&bin),
            Err(ForgeError::InvalidCanonicalEncoding)
        );
        bin.pop();
        *bin.last_mut().unwrap() = 250; // invalid FollowUp tag
        assert_eq!(
            SkillRecipe::from_canonical_bytes(&bin),
            Err(ForgeError::InvalidCanonicalEncoding)
        );
    }

    fn arb_delivery() -> impl Strategy<Value = Delivery> {
        prop::sample::select(Delivery::ALL.to_vec())
    }

    fn arb_footwork() -> impl Strategy<Value = Footwork> {
        prop::sample::select(Footwork::ALL.to_vec())
    }

    fn arb_trigger() -> impl Strategy<Value = Trigger> {
        prop::sample::select(Trigger::ALL.to_vec())
    }

    fn arb_catalyst() -> impl Strategy<Value = Catalyst> {
        prop::sample::select(Catalyst::ALL.to_vec())
    }

    fn arb_follow_up() -> impl Strategy<Value = FollowUp> {
        prop::sample::select(FollowUp::ALL.to_vec())
    }

    fn arb_valid_name() -> impl Strategy<Value = String> {
        "[A-Za-z0-9][A-Za-z0-9 _-]{0,30}[A-Za-z0-9]"
    }

    fn arb_maker() -> impl Strategy<Value = Maker> {
        prop_oneof![
            (0usize..10_000usize).prop_map(Maker::Actor),
            (any::<u64>(), any::<i32>(), any::<i32>(), any::<u8>()).prop_map(
                |(seed, x, z, slot)| Maker::Resident(LotId {
                    region: RegionId { seed, x, z },
                    slot,
                })
            ),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        #[test]
        fn proptest_skill_recipe_json_and_canonical_binary_roundtrip(
            name in arb_valid_name(),
            delivery in arb_delivery(),
            footwork in arb_footwork(),
            trigger in arb_trigger(),
            catalyst in arb_catalyst(),
            follow_up in arb_follow_up(),
        ) {
            let reg = RulesRegistry::builtin();
            let recipe = SkillRecipe::new(name, delivery, footwork, trigger, catalyst, follow_up);
            let digest = recipe.recipe_digest();
            let compiled_before = compile_skill(&recipe, reg);

            let json = recipe.to_json().unwrap();
            let from_json = SkillRecipe::from_json(&json).unwrap();
            prop_assert_eq!(&from_json, &recipe);
            prop_assert_eq!(from_json.recipe_digest(), digest);
            prop_assert_eq!(compile_skill(&from_json, reg), compiled_before);

            let bin = recipe.to_canonical_bytes().unwrap();
            let from_bin = SkillRecipe::from_canonical_bytes(&bin).unwrap();
            prop_assert_eq!(&from_bin, &recipe);
            prop_assert_eq!(from_bin.recipe_digest(), digest);
            prop_assert_eq!(compile_skill(&from_bin, reg), compiled_before);
        }

        #[test]
        fn proptest_technique_scroll_roundtrip_and_digest_validation(
            name in arb_valid_name(),
            delivery in arb_delivery(),
            footwork in arb_footwork(),
            trigger in arb_trigger(),
            catalyst in arb_catalyst(),
            follow_up in arb_follow_up(),
            maker in arb_maker(),
            tick in any::<u64>(),
            flip_idx in 0usize..32usize,
            flip_mask in 1u8..=255u8,
        ) {
            let reg = RulesRegistry::builtin();
            let recipe = SkillRecipe::new(name, delivery, footwork, trigger, catalyst, follow_up);
            match TechniqueScroll::inscribe(recipe.clone(), maker, tick, reg) {
                Err(ForgeError::RecursiveTrigger(_)) => {
                    prop_assert!(detect_recursive_trigger(delivery, trigger, follow_up).is_some());
                }
                Err(other) => {
                    prop_assert!(false, "unexpected scroll error: {:?}", other);
                }
                Ok(scroll) => {
                    let compiled = scroll.validate(reg).unwrap();
                    prop_assert!(compiled.is_valid());

                    let json = scroll.to_json().unwrap();
                    let from_json = TechniqueScroll::from_json(&json).unwrap();
                    prop_assert_eq!(&from_json, &scroll);
                    prop_assert_eq!(from_json.validate(reg), Ok(compiled));

                    let bin = scroll.to_canonical_bytes().unwrap();
                    let from_bin = TechniqueScroll::from_canonical_bytes(&bin).unwrap();
                    prop_assert_eq!(&from_bin, &scroll);
                    prop_assert_eq!(from_bin.scroll_digest(), scroll.scroll_digest());
                    prop_assert_eq!(from_bin.validate(reg), Ok(compiled));

                    // Corrupting any single byte of rules_digest must fail validation.
                    let mut corrupted_rules = scroll.clone();
                    corrupted_rules.rules_digest[flip_idx] ^= flip_mask;
                    let res = corrupted_rules.validate(reg);
                    prop_assert!(matches!(
                        res,
                        Err(ForgeError::RulesDigestMismatch | ForgeError::ZeroRulesDigest)
                    ));

                    // Corrupting any single byte of scroll_digest must fail validation and encoding.
                    let mut corrupted_digest = scroll.clone();
                    corrupted_digest.scroll_digest[flip_idx] ^= flip_mask;
                    prop_assert_eq!(
                        corrupted_digest.validate(reg),
                        Err(ForgeError::ScrollDigestMismatch)
                    );
                    prop_assert_eq!(
                        corrupted_digest.to_json(),
                        Err(ForgeError::ScrollDigestMismatch)
                    );
                    prop_assert_eq!(
                        corrupted_digest.to_canonical_bytes(),
                        Err(ForgeError::ScrollDigestMismatch)
                    );

                    // Mutating inscription tick without updating digest must fail validation.
                    let mut mutated_tick = scroll;
                    mutated_tick.tick_inscribed = mutated_tick.tick_inscribed.wrapping_add(1);
                    prop_assert_eq!(
                        mutated_tick.validate(reg),
                        Err(ForgeError::ScrollDigestMismatch)
                    );
                }
            }
        }

        #[test]
        fn proptest_malformed_recipe_and_scroll_inputs_never_panic(
            raw in prop::collection::vec(any::<u8>(), 0..=512),
            bad_schema in 2u16..=u16::MAX,
        ) {
            let reg = RulesRegistry::builtin();

            // Arbitrary bytes must never panic when decoded as JSON or canonical binary.
            let _ = SkillRecipe::from_json(&raw);
            let _ = SkillRecipe::from_canonical_bytes(&raw);
            let _ = TechniqueScroll::from_json(&raw);
            let _ = TechniqueScroll::from_canonical_bytes(&raw);

            // Unsupported schema is always cleanly rejected.
            let mut bad = signature_bladesmith_crescent();
            bad.schema = bad_schema;
            prop_assert_eq!(compile_skill(&bad, reg), Err(ForgeError::UnsupportedSchema(bad_schema)));
        }
    }
}
