//! Pure-integer 60 Hz mastery crafting session solver and apprentice quick-craft
//! pipeline shared across simulation and client inspection.
//!
//! All physical state uses fixed-point integers:
//! - temperatures in decidegrees Celsius (`temp_dc: i32`, $0.1\,^\circ\text{C}$),
//! - fractions and progress in basis points (`_bp: u16`, `0..=10_000`),
//! - purity in `0..=100` (`MAX_PURITY`),
//! - quality in `30..=100` (`MIN_CRAFT_QUALITY..=MAX_QUALITY`).
//!
//! Zero floats, zero panics, zero RNG bricking: every completed session yields a
//! usable [`Item`] stamped with a [`CraftStamp`] validated by
//! [`Item::valid_with_rules`].

use crate::{
    CraftStamp, CraftStep, DISCIPLINE_ALCHEMY, DISCIPLINE_SMITHING, Item, ItemKind,
    MAX_DISCIPLINE_LEVEL, MAX_PURITY, MAX_QUALITY, MAX_RECIPE_INPUTS, MAX_SKILL_LEVEL, MAX_STREAK,
    Maker, QualityTier, RECIPE_BLADE, RECIPE_HERBAL_TONIC, RECIPE_POT, RECIPE_WAYFARER_RATION,
    RecipeDef, RecipeId, RulesRegistry,
};
use serde::de::{self, SeqAccess, Visitor};
use serde::ser::{SerializeSeq, SerializeStruct};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// Basis-point unity (`100.00%`).
pub const BP_SCALE: u16 = 10_000;
/// Ambient room temperature in decidegrees Celsius (`20.0 C`).
pub const AMBIENT_TEMP_DC: i32 = 200;
/// Minimum clamped temperature in decidegrees Celsius (`-20.0 C`).
pub const MIN_TEMP_DC: i32 = -200;
/// Maximum clamped temperature in decidegrees Celsius (`1600.0 C`).
pub const MAX_TEMP_DC: i32 = 16_000;
/// Water boiling plateau in decidegrees Celsius (`100.0 C`).
pub const WATER_BOIL_DC: i32 = 1_000;
/// Floor quality for any completed craft (matches `craft::quality(0)`).
pub const MIN_CRAFT_QUALITY: u8 = 30;
/// Ceiling quality for the Apprentice / Quick-Craft path (`Standard` tier).
pub const QUICK_CRAFT_MAX_QUALITY: u8 = 71;
/// Minimum mastery quality required to earn a signature [`MakerTrait`].
pub const MAKER_TRAIT_MIN_QUALITY: u8 = 85;
/// Minimum output purity required to earn a signature [`MakerTrait`].
pub const MAKER_TRAIT_MIN_PURITY: u8 = 80;
/// Maximum purity achievable from zero-purity barter inputs without genuine
/// refinement passes or catalysts.
pub const ANTI_LAUNDERING_BASE_CAP: u8 = 50;
/// Maximum tracked genuine refinement actions per session.
pub const MAX_REFINEMENT_ACTIONS: u8 = 20;
/// Maximum cumulative 60 Hz ticks tracked in a single crafting session (10 min).
pub const MAX_SESSION_TICKS: u32 = 60 * 60 * 10;
/// Maximum Orton pyrometric heat-work integral before saturation.
pub const MAX_HEAT_WORK: u32 = 20_000;
/// Maximum interactive non-terminal steps recorded in one session replay log.
pub const MAX_SESSION_EVENTS: usize = 64;
/// Maximum accepted JSON size for [`CraftSession::from_json`].
pub const MAX_SESSION_JSON_BYTES: usize = 16 * 1024;

/// Quality stride per quantized [`Item`] provenance skill level (`14`).
const QUALITY_STRIDE_PER_LEVEL: u8 = 14;

/// Smithing critical temperatures (decidegrees Celsius).
const SMITH_EUTECTOID_DC: i32 = 7_270;
const SMITH_AUSTENITE_MIN_DC: i32 = 7_800;
const SMITH_AUSTENITE_MAX_DC: i32 = 9_200;
const SMITH_COARSEN_DC: i32 = 9_600;
pub const SMITH_QUENCH_START_MIN_DC: i32 = 6_500;
const SMITH_PEARLITE_NOSE_MIN_DC: i32 = 5_000;
const SMITH_PEARLITE_NOSE_PEAK_DC: i32 = 6_000;
const SMITH_PEARLITE_NOSE_MAX_DC: i32 = 7_000;
const SMITH_BAINITE_NOSE_MIN_DC: i32 = 3_000;
const SMITH_BAINITE_NOSE_PEAK_DC: i32 = 4_000;
const SMITH_MARTENSITE_START_DC: i32 = 3_000;
pub const SMITH_MARTENSITE_FINISH_DC: i32 = 1_000;
const SMITH_TEMPER_MIN_DC: i32 = 2_000;
const SMITH_TEMPER_STRAW_MAX_DC: i32 = 2_399;
const SMITH_TEMPER_PURPLE_MAX_DC: i32 = 2_799;
const SMITH_TEMPER_BLUE_MAX_DC: i32 = 3_200;

/// Pottery firing and reduction thresholds (decidegrees Celsius / heat-work).
const POTTERY_SINTER_ONSET_DC: i32 = 8_000;
const POTTERY_REDOX_MIN_DC: i32 = 9_000;
const POTTERY_REDOX_MAX_DC: i32 = 13_200;
const POTTERY_CONE_06_HW: u32 = 200;
const POTTERY_CONE_6_HW: u32 = 1_000;
const POTTERY_CONE_10_MIN_HW: u32 = 2_500;
const POTTERY_CONE_10_MAX_HW: u32 = 4_500;

/// Cooking & tea chemistry thresholds (decidegrees Celsius / basis points).
const COOK_EVAP_MOISTURE_FLOOR_BP: u16 = 1_500;
const COOK_MAILLARD_MIN_DC: i32 = 1_350;
const COOK_MAILLARD_MAX_DC: i32 = 1_650;
const COOK_CARAMEL_MAX_DC: i32 = 1_850;
const TEA_STEEP_MIN_DC: i32 = 600;
const TEA_THEANINE_MAX_DC: i32 = 850;
const TEA_STEEP_MAX_DC: i32 = 1_050;
const TEA_MIN_MOISTURE_BP: u16 = 2_000;

/// Crafting discipline solver family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CraftDiscipline {
    Smithing,
    Pottery,
    Alchemy,
    CookingTea,
}

impl CraftDiscipline {
    /// Resolve the physical solver discipline for a validated [`RecipeDef`].
    pub fn for_recipe(recipe: &RecipeDef) -> Self {
        match recipe.id {
            RECIPE_BLADE => Self::Smithing,
            RECIPE_POT => Self::Pottery,
            RECIPE_HERBAL_TONIC => Self::Alchemy,
            RECIPE_WAYFARER_RATION => Self::CookingTea,
            _ => match recipe.output {
                ItemKind::Blade => Self::Smithing,
                ItemKind::Pot => Self::Pottery,
                ItemKind::HerbalTonic => Self::Alchemy,
                ItemKind::WayfarerRation => Self::CookingTea,
                _ if recipe.discipline == DISCIPLINE_SMITHING => Self::Smithing,
                _ if recipe.discipline == DISCIPLINE_ALCHEMY => Self::Alchemy,
                _ => Self::Pottery,
            },
        }
    }
}

/// Crafting execution path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CraftMode {
    /// Single-step apprentice craft: always produces a usable `Standard` item.
    QuickCraft,
    /// Interactive 60 Hz physical process solver.
    Mastery,
}

/// Lifecycle state of an interactive [`CraftSession`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SessionStatus {
    Active,
    Finished,
    Cancelled,
}

/// Optional cross-discipline catalyst supplied at session start.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum Catalyst {
    #[default]
    None,
    /// Borax/flux salt: pairs best with Smithing (slag scrubbing & grain control).
    FluxSalt,
    /// Wood-ash mineral glaze: pairs best with Pottery (Celadon/Oxblood boost).
    WoodAshGlaze,
    /// Triple-distilled solvent: pairs best with Alchemy (volatile retention & purity).
    PureSolvent,
    /// Soft mountain spring water: pairs best with Cooking/Tea (clean steep & deglaze).
    SpringWater,
    /// Refined hardwood charcoal: general thermal catalyst across heat disciplines.
    RefinedCharcoal,
}

impl Catalyst {
    pub fn is_none(self) -> bool {
        self == Self::None
    }

    /// Whether this catalyst is the primary cross-discipline match for `discipline`.
    pub fn matches_discipline(self, discipline: CraftDiscipline) -> bool {
        matches!(
            (self, discipline),
            (Self::FluxSalt, CraftDiscipline::Smithing)
                | (Self::WoodAshGlaze, CraftDiscipline::Pottery)
                | (Self::PureSolvent, CraftDiscipline::Alchemy)
                | (Self::SpringWater, CraftDiscipline::CookingTea)
        )
    }

    /// Purity bonus granted by this catalyst (`0..=18`).
    pub fn purity_bonus(self, discipline: CraftDiscipline) -> u8 {
        if self == Self::None {
            0
        } else if self.matches_discipline(discipline) {
            18
        } else if self == Self::RefinedCharcoal
            && matches!(
                discipline,
                CraftDiscipline::Smithing | CraftDiscipline::Pottery | CraftDiscipline::CookingTea
            )
        {
            12
        } else {
            6
        }
    }

    /// Quality bonus granted by this catalyst (`0..=6`).
    pub fn quality_bonus(self, discipline: CraftDiscipline) -> u8 {
        if self == Self::None {
            0
        } else if self.matches_discipline(discipline) {
            6
        } else if self == Self::RefinedCharcoal {
            4
        } else {
            2
        }
    }
}

/// Quenching medium for Smithing Scheil TTT cooling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum QuenchMedium {
    /// Fastest cooling (`-140 dc/tick`): peak martensite, highest quench stress.
    Water,
    /// Balanced cooling (`-75 dc/tick`): high martensite + modest bainite, low stress.
    EmulsionOil,
    /// Slow cooling (`-10 dc/tick`): pearlite/bainite dominant, tough springy blade.
    Air,
}

impl QuenchMedium {
    /// Cooling magnitude in decidegrees Celsius per 60 Hz tick.
    pub fn cooling_dc_per_tick(self) -> i32 {
        match self {
            Self::Water => 140,
            Self::EmulsionOil => 75,
            Self::Air => 10,
        }
    }

    /// Thermal-shock stress accumulated per tick while forming martensite.
    fn martensite_stress_per_tick(self) -> u16 {
        match self {
            Self::Water => 170,
            Self::EmulsionOil => 35,
            Self::Air => 0,
        }
    }
}

/// Oxide interference temper color bands for Smithing (`200-320 C`).
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum TemperColor {
    #[default]
    None,
    /// `200.0..=239.9 C` (`2_000..=2_399 dc`): razor-hard blade edge.
    PaleStraw,
    /// `240.0..=279.9 C` (`2_400..=2_799 dc`): balanced sword toughness & edge.
    Purple,
    /// `280.0..=320.0 C` (`2_800..=3_200 dc`): resilient spring temper.
    SpringBlue,
    /// `> 320.0 C` (`> 3_200 dc`): softened steel, recoverable by re-austenitizing.
    OverTemperedGrey,
}

impl TemperColor {
    fn rank(self) -> u8 {
        match self {
            Self::None => 0,
            Self::PaleStraw => 1,
            Self::Purple => 2,
            Self::SpringBlue => 3,
            Self::OverTemperedGrey => 4,
        }
    }

    /// Derive the oxide band reached at `temp_dc`.
    pub fn for_temp_dc(temp_dc: i32) -> Self {
        if temp_dc < SMITH_TEMPER_MIN_DC {
            Self::None
        } else if temp_dc <= SMITH_TEMPER_STRAW_MAX_DC {
            Self::PaleStraw
        } else if temp_dc <= SMITH_TEMPER_PURPLE_MAX_DC {
            Self::Purple
        } else if temp_dc <= SMITH_TEMPER_BLUE_MAX_DC {
            Self::SpringBlue
        } else {
            Self::OverTemperedGrey
        }
    }
}

/// Orton pyrometric cone maturity bands for Pottery heat-work.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum OrtonCone {
    #[default]
    Unfired,
    BisqueCone06,
    MidFireCone6,
    StonewareCone10,
    OverFiredBlister,
}

impl OrtonCone {
    pub fn from_heat_work(heat_work: u32) -> Self {
        if heat_work < POTTERY_CONE_06_HW {
            Self::Unfired
        } else if heat_work < POTTERY_CONE_6_HW {
            Self::BisqueCone06
        } else if heat_work < POTTERY_CONE_10_MIN_HW {
            Self::MidFireCone6
        } else if heat_work <= POTTERY_CONE_10_MAX_HW {
            Self::StonewareCone10
        } else {
            Self::OverFiredBlister
        }
    }
}

/// Kiln damper redox atmosphere controlling `Fe2O3 <-> FeO` glaze chemistry.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum KilnAtmosphere {
    #[default]
    Oxidizing,
    Neutral,
    Reducing,
}

impl KilnAtmosphere {
    fn next(self) -> Self {
        match self {
            Self::Oxidizing => Self::Reducing,
            Self::Reducing => Self::Neutral,
            Self::Neutral => Self::Oxidizing,
        }
    }
}

/// Resulting ceramic glaze finish from cone vitrification and iron reduction.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum GlazeFinish {
    #[default]
    RawEarthenware,
    ClearOxidized,
    /// Jade-green ferrous (`FeO`) reduction glaze.
    Celadon,
    /// Deep copper/iron heavy reduction glaze.
    Oxblood,
}

/// Solvent medium for botanical Alchemy extraction.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum ExtractionSolvent {
    #[default]
    Water,
    HydroAlcohol,
    ColdGlycerin,
}

impl ExtractionSolvent {
    /// `(sweet_min_dc, sweet_max_dc, scorch_dc)` in decidegrees Celsius.
    pub fn temp_band_dc(self) -> (i32, i32, i32) {
        match self {
            Self::Water => (750, 920, 980),
            Self::HydroAlcohol => (550, 720, 780),
            Self::ColdGlycerin => (300, 500, 650),
        }
    }

    fn extraction_rate_bp(self) -> u16 {
        match self {
            Self::Water => 110,
            Self::HydroAlcohol => 145,
            Self::ColdGlycerin => 85,
        }
    }
}

/// Active focus inside the Cooking & Tea discipline.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum CulinaryFocus {
    #[default]
    RationSear,
    TeaInfusion,
}

/// Tea steep chemical balance (`L-theanine` vs. `EGCG` catechins).
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum TeaProfile {
    #[default]
    Delicate,
    BalancedUmami,
    FullBodied,
    /// Over-steeped high-EGCG infusion: remains usable as an astringent drink
    /// or natural dye mordant (zero bricking).
    AstringentMordant,
}

/// Signature mastery maker traits awarded at `quality >= 85` and `purity >= 80`
/// when the discipline's physical sweet spot is satisfied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum MakerTrait {
    MasterworkTemper,
    HeirloomVessel,
    AirtightSeal,
    ClearInfusion,
}

impl MakerTrait {
    /// Signature mastery trait belonging to `discipline`.
    pub fn for_discipline(discipline: CraftDiscipline) -> Self {
        match discipline {
            CraftDiscipline::Smithing => Self::MasterworkTemper,
            CraftDiscipline::Pottery => Self::HeirloomVessel,
            CraftDiscipline::Alchemy => Self::AirtightSeal,
            CraftDiscipline::CookingTea => Self::ClearInfusion,
        }
    }
}

/// Optional discipline-specific parameter accompanying a [`CraftStep`].
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum StepOption {
    #[default]
    None,
    Quench(QuenchMedium),
    KilnAtmosphere(KilnAtmosphere),
    Solvent(ExtractionSolvent),
    CulinaryFocus(CulinaryFocus),
    TargetTempDc(i32),
}

/// Fixed-capacity bounded list of player-selected input slot purities (`0..=100`).
/// Zero heap allocations (`Copy`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct InputPurities {
    values: [u8; MAX_RECIPE_INPUTS],
    len: u8,
}

impl InputPurities {
    /// Validate and store up to [`MAX_RECIPE_INPUTS`] purities in `0..=100`.
    pub fn new(purities: &[u8]) -> Result<Self, CraftSessionError> {
        if purities.len() > MAX_RECIPE_INPUTS {
            return Err(CraftSessionError::TooManyInputs);
        }
        let mut values = [0u8; MAX_RECIPE_INPUTS];
        for (slot, &purity) in values.iter_mut().zip(purities.iter()) {
            if purity > MAX_PURITY {
                return Err(CraftSessionError::PurityOutOfRange);
            }
            *slot = purity;
        }
        Ok(Self {
            values,
            len: purities.len() as u8,
        })
    }

    /// Store up to [`MAX_RECIPE_INPUTS`] purities, clamping each to `0..=100`.
    pub fn from_clamped(purities: &[u8]) -> Self {
        let count = purities.len().min(MAX_RECIPE_INPUTS);
        let mut values = [0u8; MAX_RECIPE_INPUTS];
        for (slot, &purity) in values.iter_mut().zip(purities.iter().take(count)) {
            *slot = purity.min(MAX_PURITY);
        }
        Self {
            values,
            len: count as u8,
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.values[..usize::from(self.len)]
    }

    pub fn len(&self) -> usize {
        usize::from(self.len)
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Integer mean purity (`0` when empty).
    pub fn mean(&self) -> u8 {
        if self.len == 0 {
            return 0;
        }
        let sum: u16 = self.as_slice().iter().map(|&p| u16::from(p)).sum();
        (sum / u16::from(self.len)).min(u16::from(MAX_PURITY)) as u8
    }

    /// Maximum input purity (`0` when empty).
    pub fn max(&self) -> u8 {
        self.as_slice().iter().copied().max().unwrap_or(0)
    }

    pub fn valid(&self) -> bool {
        usize::from(self.len) <= MAX_RECIPE_INPUTS
            && self.as_slice().iter().all(|&p| p <= MAX_PURITY)
            && self.values[usize::from(self.len)..].iter().all(|&p| p == 0)
    }
}

impl Serialize for InputPurities {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let slice = self.as_slice();
        let mut seq = s.serialize_seq(Some(slice.len()))?;
        for &purity in slice {
            seq.serialize_element(&purity)?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for InputPurities {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct InputPuritiesVisitor;
        impl<'de> Visitor<'de> for InputPuritiesVisitor {
            type Value = InputPurities;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(
                    f,
                    "a sequence of at most {MAX_RECIPE_INPUTS} purities in 0..={MAX_PURITY}"
                )
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut values = [0u8; MAX_RECIPE_INPUTS];
                let mut len = 0usize;
                while let Some(purity) = seq.next_element::<u8>()? {
                    if len >= MAX_RECIPE_INPUTS {
                        return Err(de::Error::invalid_length(MAX_RECIPE_INPUTS + 1, &self));
                    }
                    if purity > MAX_PURITY {
                        return Err(de::Error::custom("input purity exceeds 100"));
                    }
                    values[len] = purity;
                    len += 1;
                }
                Ok(InputPurities {
                    values,
                    len: len as u8,
                })
            }
        }
        d.deserialize_seq(InputPuritiesVisitor)
    }
}

/// Errors returned by [`CraftSession`] and [`quick_craft`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CraftSessionError {
    UnknownRecipe,
    InvalidRecipe,
    UnsupportedMaker,
    TooManyInputs,
    PurityOutOfRange,
    SessionClosed,
    ActionLogFull,
    InvalidSessionState,
}

impl fmt::Display for CraftSessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownRecipe => f.write_str("Unknown recipe"),
            Self::InvalidRecipe => f.write_str("Recipe output is not craftable"),
            Self::UnsupportedMaker => {
                f.write_str("Interactive and quick crafting require a player actor maker")
            }
            Self::TooManyInputs => f.write_str("Too many recipe inputs"),
            Self::PurityOutOfRange => f.write_str("Input purity exceeds 100"),
            Self::SessionClosed => f.write_str("Crafting session is already closed"),
            Self::ActionLogFull => f.write_str("Crafting session action log is full"),
            Self::InvalidSessionState => f.write_str("Crafting session state failed validation"),
        }
    }
}

/// Configuration for starting a [`CraftSession`] or running [`quick_craft`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CraftSessionConfig {
    pub recipe_id: RecipeId,
    pub maker_id: Maker,
    pub started_tick: u64,
    pub dedication_level: u8,
    pub input_purities: InputPurities,
    #[serde(default)]
    pub streak: u8,
    #[serde(default)]
    pub catalyst: Catalyst,
}

impl Serialize for CraftSessionConfig {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let hr = s.is_human_readable();
        let include_streak = !hr || self.streak != 0;
        let include_catalyst = !hr || !self.catalyst.is_none();
        let fields = 5 + usize::from(include_streak) + usize::from(include_catalyst);
        let mut out = s.serialize_struct("CraftSessionConfig", fields)?;
        out.serialize_field("recipe_id", &self.recipe_id)?;
        out.serialize_field("maker_id", &self.maker_id)?;
        out.serialize_field("started_tick", &self.started_tick)?;
        out.serialize_field("dedication_level", &self.dedication_level)?;
        out.serialize_field("input_purities", &self.input_purities)?;
        if include_streak {
            out.serialize_field("streak", &self.streak)?;
        }
        if include_catalyst {
            out.serialize_field("catalyst", &self.catalyst)?;
        }
        out.end()
    }
}

/// One recorded non-terminal crafting action with elapsed ticks since the
/// previous event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CraftSessionEvent {
    #[serde(default)]
    pub dt_ticks: u16,
    pub step: CraftStep,
    #[serde(default)]
    pub option: StepOption,
}

impl CraftSessionEvent {
    const PLACEHOLDER: Self = Self {
        dt_ticks: 0,
        step: CraftStep::Start,
        option: StepOption::None,
    };
}

impl Serialize for CraftSessionEvent {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let hr = s.is_human_readable();
        let include_dt = !hr || self.dt_ticks != 0;
        let include_opt = !hr || self.option != StepOption::None;
        let fields = 1 + usize::from(include_dt) + usize::from(include_opt);
        let mut out = s.serialize_struct("CraftSessionEvent", fields)?;
        if include_dt {
            out.serialize_field("dt_ticks", &self.dt_ticks)?;
        }
        out.serialize_field("step", &self.step)?;
        if include_opt {
            out.serialize_field("option", &self.option)?;
        }
        out.end()
    }
}

/// Fixed-capacity stack log of up to [`MAX_SESSION_EVENTS`] non-terminal steps.
/// Zero heap allocations (`Copy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionEvents {
    events: [CraftSessionEvent; MAX_SESSION_EVENTS],
    len: u8,
}

impl Default for SessionEvents {
    fn default() -> Self {
        Self {
            events: [CraftSessionEvent::PLACEHOLDER; MAX_SESSION_EVENTS],
            len: 0,
        }
    }
}

impl SessionEvents {
    pub fn as_slice(&self) -> &[CraftSessionEvent] {
        &self.events[..usize::from(self.len)]
    }

    pub fn len(&self) -> usize {
        usize::from(self.len)
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn push(&mut self, event: CraftSessionEvent) -> Result<(), CraftSessionError> {
        let idx = usize::from(self.len);
        if idx >= MAX_SESSION_EVENTS {
            return Err(CraftSessionError::ActionLogFull);
        }
        self.events[idx] = event;
        self.len += 1;
        Ok(())
    }
}

impl Serialize for SessionEvents {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let slice = self.as_slice();
        let mut seq = s.serialize_seq(Some(slice.len()))?;
        for event in slice {
            seq.serialize_element(event)?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for SessionEvents {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct SessionEventsVisitor;
        impl<'de> Visitor<'de> for SessionEventsVisitor {
            type Value = SessionEvents;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(
                    f,
                    "a sequence of at most {MAX_SESSION_EVENTS} session events"
                )
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut out = SessionEvents::default();
                while let Some(event) = seq.next_element::<CraftSessionEvent>()? {
                    if out.push(event).is_err() {
                        return Err(de::Error::invalid_length(MAX_SESSION_EVENTS + 1, &self));
                    }
                }
                Ok(out)
            }
        }
        d.deserialize_seq(SessionEventsVisitor)
    }
}

/// Terminal closing step recorded when a session finishes or is cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TerminalKind {
    Finish,
    Cancel,
}

/// Closing step and ticks elapsed between the last active step and closure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalAction {
    #[serde(default)]
    pub dt_ticks: u16,
    pub kind: TerminalKind,
}

impl Serialize for TerminalAction {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let hr = s.is_human_readable();
        let include_dt = !hr || self.dt_ticks != 0;
        let fields = 1 + usize::from(include_dt);
        let mut out = s.serialize_struct("TerminalAction", fields)?;
        if include_dt {
            out.serialize_field("dt_ticks", &self.dt_ticks)?;
        }
        out.serialize_field("kind", &self.kind)?;
        out.end()
    }
}

/// Canonical unforgeable wire representation of a [`CraftSession`].
///
/// Carries ONLY initial [`CraftSessionConfig`], the bounded action log
/// (`events`), ticks elapsed since the last step (`trailing_ticks`), and an
/// optional [`TerminalAction`]. No mutable physics counters (`impurity_bp`,
/// `refinement_actions`, `temp_dc`, `process`, etc.) are ever serialized or
/// trusted on decode; every counter is recomputed deterministically via
/// [`CraftSession::from_replay`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CraftSessionReplay {
    pub config: CraftSessionConfig,
    #[serde(default)]
    pub events: SessionEvents,
    #[serde(default)]
    pub trailing_ticks: u16,
    #[serde(default)]
    pub terminal: Option<TerminalAction>,
}

impl Serialize for CraftSessionReplay {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let hr = s.is_human_readable();
        let include_events = !hr || !self.events.is_empty();
        let include_trailing = !hr || self.trailing_ticks != 0;
        let include_terminal = !hr || self.terminal.is_some();
        let fields = 1
            + usize::from(include_events)
            + usize::from(include_trailing)
            + usize::from(include_terminal);
        let mut out = s.serialize_struct("CraftSessionReplay", fields)?;
        out.serialize_field("config", &self.config)?;
        if include_events {
            out.serialize_field("events", &self.events)?;
        }
        if include_trailing {
            out.serialize_field("trailing_ticks", &self.trailing_ticks)?;
        }
        if include_terminal {
            out.serialize_field("terminal", &self.terminal)?;
        }
        out.end()
    }
}

/// Smithing pure-integer metallurgical state (Scheil TTT + oxide temper bands).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmithingState {
    pub austenite_bp: u16,
    pub martensite_bp: u16,
    pub bainite_bp: u16,
    pub pearlite_bp: u16,
    pub grain_coarsening_bp: u16,
    pub quench_stress_bp: u16,
    pub temper_color: TemperColor,
    pub temper_soak_bp: u16,
    pub quench_medium: Option<QuenchMedium>,
    pub quenching: bool,
    pub reheated_after_overtemper: bool,
}

impl Default for SmithingState {
    fn default() -> Self {
        Self {
            austenite_bp: 0,
            martensite_bp: 0,
            bainite_bp: 0,
            pearlite_bp: BP_SCALE,
            grain_coarsening_bp: 0,
            quench_stress_bp: 0,
            temper_color: TemperColor::None,
            temper_soak_bp: 0,
            quench_medium: None,
            quenching: false,
            reheated_after_overtemper: false,
        }
    }
}

impl SmithingState {
    pub fn phase_sum_bp(&self) -> u32 {
        u32::from(self.austenite_bp)
            + u32::from(self.martensite_bp)
            + u32::from(self.bainite_bp)
            + u32::from(self.pearlite_bp)
    }

    pub fn valid(&self) -> bool {
        self.phase_sum_bp() <= u32::from(BP_SCALE)
            && self.grain_coarsening_bp <= BP_SCALE
            && self.quench_stress_bp <= BP_SCALE
            && self.temper_soak_bp <= BP_SCALE
            && (!self.quenching || self.quench_medium.is_some())
    }
}

/// Pottery pure-integer ceramic state (centering, Orton heat-work, redox glaze).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PotteryState {
    pub centering_bp: u16,
    pub wall_uniformity_bp: u16,
    pub heat_work: u32,
    pub cone: OrtonCone,
    pub atmosphere: KilnAtmosphere,
    pub fe_reduction_bp: u16,
    pub glaze: GlazeFinish,
    pub firing: bool,
}

impl PotteryState {
    pub fn valid(&self) -> bool {
        self.centering_bp <= BP_SCALE
            && self.wall_uniformity_bp <= BP_SCALE
            && self.heat_work <= MAX_HEAT_WORK
            && self.fe_reduction_bp <= BP_SCALE
            && self.cone == OrtonCone::from_heat_work(self.heat_work)
            && self.glaze == expected_glaze(self.cone, self.fe_reduction_bp)
    }
}

/// Alchemy pure-integer extraction state (solvent window, volatiles, scorch).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlchemyState {
    pub solvent: ExtractionSolvent,
    pub extracted_potency_bp: u16,
    pub volatile_aromatics_bp: u16,
    pub scorch_load_bp: u16,
    pub sealed_bp: u16,
}

impl Default for AlchemyState {
    fn default() -> Self {
        Self {
            solvent: ExtractionSolvent::Water,
            extracted_potency_bp: 0,
            volatile_aromatics_bp: BP_SCALE,
            scorch_load_bp: 0,
            sealed_bp: 0,
        }
    }
}

impl AlchemyState {
    pub fn valid(&self) -> bool {
        self.extracted_potency_bp <= BP_SCALE
            && self.volatile_aromatics_bp <= BP_SCALE
            && self.scorch_load_bp <= BP_SCALE
            && self.sealed_bp <= BP_SCALE
    }
}

/// Cooking & tea pure-integer thermal and steep chemistry state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CookingTeaState {
    pub focus: CulinaryFocus,
    pub moisture_bp: u16,
    pub maillard_bp: u16,
    pub caramel_bp: u16,
    pub char_bp: u16,
    pub deglaze_count: u8,
    pub theanine_bp: u16,
    pub egcg_bp: u16,
    pub steep_ticks: u32,
    pub tea_profile: TeaProfile,
}

impl Default for CookingTeaState {
    fn default() -> Self {
        Self {
            focus: CulinaryFocus::RationSear,
            moisture_bp: 6_000,
            maillard_bp: 0,
            caramel_bp: 0,
            char_bp: 0,
            deglaze_count: 0,
            theanine_bp: 0,
            egcg_bp: 0,
            steep_ticks: 0,
            tea_profile: TeaProfile::Delicate,
        }
    }
}

impl CookingTeaState {
    pub fn valid(&self) -> bool {
        self.moisture_bp <= BP_SCALE
            && self.maillard_bp <= BP_SCALE
            && self.caramel_bp <= BP_SCALE
            && self.char_bp <= BP_SCALE
            && self.theanine_bp <= BP_SCALE
            && self.egcg_bp <= BP_SCALE
            && self.steep_ticks <= MAX_SESSION_TICKS
            && self.tea_profile
                == expected_tea_profile(self.theanine_bp, self.egcg_bp, self.steep_ticks)
    }

    pub fn usable_as_dye_mordant(&self) -> bool {
        self.tea_profile == TeaProfile::AstringentMordant
    }
}

/// Tagged discipline-specific process state inside [`CraftSession`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisciplineProcess {
    Smithing(SmithingState),
    Pottery(PotteryState),
    Alchemy(AlchemyState),
    CookingTea(CookingTeaState),
}

impl DisciplineProcess {
    fn for_discipline(discipline: CraftDiscipline) -> Self {
        match discipline {
            CraftDiscipline::Smithing => Self::Smithing(SmithingState::default()),
            CraftDiscipline::Pottery => Self::Pottery(PotteryState::default()),
            CraftDiscipline::Alchemy => Self::Alchemy(AlchemyState::default()),
            CraftDiscipline::CookingTea => Self::CookingTea(CookingTeaState::default()),
        }
    }

    pub fn discipline(&self) -> CraftDiscipline {
        match self {
            Self::Smithing(_) => CraftDiscipline::Smithing,
            Self::Pottery(_) => CraftDiscipline::Pottery,
            Self::Alchemy(_) => CraftDiscipline::Alchemy,
            Self::CookingTea(_) => CraftDiscipline::CookingTea,
        }
    }

    pub fn valid(&self) -> bool {
        match self {
            Self::Smithing(s) => s.valid(),
            Self::Pottery(s) => s.valid(),
            Self::Alchemy(s) => s.valid(),
            Self::CookingTea(s) => s.valid(),
        }
    }
}

/// Serde adapter for `crate::QualityTier` (which does not derive serde in `craft.rs`).
mod quality_tier_serde {
    use crate::QualityTier;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    enum TierWire {
        Standard,
        Masterwork,
        Legendary,
    }

    pub fn serialize<S: Serializer>(tier: &QualityTier, s: S) -> Result<S::Ok, S::Error> {
        let wire = match tier {
            QualityTier::Standard => TierWire::Standard,
            QualityTier::Masterwork => TierWire::Masterwork,
            QualityTier::Legendary => TierWire::Legendary,
        };
        wire.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<QualityTier, D::Error> {
        Ok(match TierWire::deserialize(d)? {
            TierWire::Standard => QualityTier::Standard,
            TierWire::Masterwork => QualityTier::Masterwork,
            TierWire::Legendary => QualityTier::Legendary,
        })
    }
}

/// Deterministic output of either [`quick_craft`] or finishing a [`CraftSession`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CraftOutcome {
    pub mode: CraftMode,
    pub item: Item,
    /// Fine-grained pure-integer execution quality in `30..=100`.
    pub quality: u8,
    /// Output purity in `0..=100` (always equals `item.purity`).
    pub purity: u8,
    #[serde(with = "quality_tier_serde")]
    pub tier: QualityTier,
    pub execution_score_bp: u16,
    #[serde(default)]
    pub maker_trait: Option<MakerTrait>,
    #[serde(default)]
    pub catalyst_used: Catalyst,
    #[serde(default)]
    pub usable_as_dye_mordant: bool,
}

// Omit default/empty optional fields ONLY in human-readable JSON; always encode
// every field in positional order for binary codecs.
impl Serialize for CraftOutcome {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let hr = s.is_human_readable();
        let include_trait = !hr || self.maker_trait.is_some();
        let include_catalyst = !hr || !self.catalyst_used.is_none();
        let include_mordant = !hr || self.usable_as_dye_mordant;
        let fields = 6
            + usize::from(include_trait)
            + usize::from(include_catalyst)
            + usize::from(include_mordant);
        let mut out = s.serialize_struct("CraftOutcome", fields)?;
        out.serialize_field("mode", &self.mode)?;
        out.serialize_field("item", &self.item)?;
        out.serialize_field("quality", &self.quality)?;
        out.serialize_field("purity", &self.purity)?;
        struct TierAdapter(QualityTier);
        impl Serialize for TierAdapter {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                quality_tier_serde::serialize(&self.0, s)
            }
        }
        out.serialize_field("tier", &TierAdapter(self.tier))?;
        out.serialize_field("execution_score_bp", &self.execution_score_bp)?;
        if include_trait {
            out.serialize_field("maker_trait", &self.maker_trait)?;
        }
        if include_catalyst {
            out.serialize_field("catalyst_used", &self.catalyst_used)?;
        }
        if include_mordant {
            out.serialize_field("usable_as_dye_mordant", &self.usable_as_dye_mordant)?;
        }
        out.end()
    }
}

/// Exact mathematically reachable `(min_quality, max_quality)` bounds for a
/// [`CraftOutcome`] given its mode, discipline, execution score, purity, and
/// catalyst (spanning `dedication_bp` in `0..=10_000`).
pub fn reachable_quality_bounds(
    mode: CraftMode,
    discipline: CraftDiscipline,
    execution_score_bp: u16,
    purity: u8,
    catalyst: Catalyst,
) -> (u8, u8) {
    let purity = purity.min(MAX_PURITY);
    match mode {
        CraftMode::QuickCraft => {
            let purity_part = (u16::from(purity) * 14) / 100;
            let cat_part = u16::from(catalyst.quality_bonus(discipline).min(5));
            let min_q = u16::from(MIN_CRAFT_QUALITY)
                .saturating_add(purity_part)
                .saturating_add(cat_part)
                .min(u16::from(QUICK_CRAFT_MAX_QUALITY)) as u8;
            let max_q = u16::from(MIN_CRAFT_QUALITY)
                .saturating_add(22)
                .saturating_add(purity_part)
                .saturating_add(cat_part)
                .min(u16::from(QUICK_CRAFT_MAX_QUALITY)) as u8;
            (min_q, max_q)
        }
        CraftMode::Mastery => {
            let exec_part =
                (u32::from(execution_score_bp.min(BP_SCALE)) * 44 / u32::from(BP_SCALE)) as u16;
            let purity_part = (u16::from(purity) * 12) / 100;
            let cat_part = u16::from(catalyst.quality_bonus(discipline));
            let base = u16::from(MIN_CRAFT_QUALITY)
                .saturating_add(exec_part)
                .saturating_add(purity_part)
                .saturating_add(cat_part);
            let min_q = base.clamp(u16::from(MIN_CRAFT_QUALITY), u16::from(MAX_QUALITY)) as u8;
            let max_q = base
                .saturating_add(14)
                .clamp(u16::from(MIN_CRAFT_QUALITY), u16::from(MAX_QUALITY))
                as u8;
            (min_q, max_q)
        }
    }
}

impl CraftOutcome {
    /// Validate this outcome, its metadata consistency, and its stamped
    /// [`Item`] against `registry`.
    pub fn valid_with_rules(&self, makers: usize, tick: u64, registry: &RulesRegistry) -> bool {
        if !self.item.valid_with_rules(makers, tick, registry) {
            return false;
        }
        let Some(prov) = self.item.provenance else {
            return false;
        };
        if !matches!(prov.maker_id, Maker::Actor(_)) {
            return false;
        }
        let Some(stamp) = self.item.craft_stamp else {
            return false;
        };
        let Some(recipe) = registry.recipe(stamp.recipe_id) else {
            return false;
        };
        let discipline = CraftDiscipline::for_recipe(recipe);

        if !(MIN_CRAFT_QUALITY..=MAX_QUALITY).contains(&self.quality)
            || prov.skill_level != quantized_skill_level(self.quality)
            || self.purity > MAX_PURITY
            || self.purity != self.item.purity
            || self.execution_score_bp > BP_SCALE
        {
            return false;
        }

        let (min_q, max_q) = reachable_quality_bounds(
            self.mode,
            discipline,
            self.execution_score_bp,
            self.purity,
            self.catalyst_used,
        );
        if !(min_q..=max_q).contains(&self.quality) {
            return false;
        }

        if let Some(maker_trait) = self.maker_trait
            && (self.mode != CraftMode::Mastery
                || self.quality < MAKER_TRAIT_MIN_QUALITY
                || self.purity < MAKER_TRAIT_MIN_PURITY
                || maker_trait != MakerTrait::for_discipline(discipline))
        {
            return false;
        }

        if self.usable_as_dye_mordant
            && (self.mode != CraftMode::Mastery
                || discipline != CraftDiscipline::CookingTea
                || self.maker_trait == Some(MakerTrait::ClearInfusion))
        {
            return false;
        }

        match self.mode {
            CraftMode::QuickCraft => {
                self.tier == QualityTier::Standard
                    && self.quality <= QUICK_CRAFT_MAX_QUALITY
                    && self.execution_score_bp == 5_000
                    && prov.streak == 0
                    && self.maker_trait.is_none()
                    && !self.usable_as_dye_mordant
            }
            CraftMode::Mastery => {
                let expected_tier =
                    if self.quality >= 96 && self.purity >= 90 && self.maker_trait.is_some() {
                        QualityTier::Legendary
                    } else if self.quality >= MAKER_TRAIT_MIN_QUALITY {
                        QualityTier::Masterwork
                    } else {
                        QualityTier::Standard
                    };
                self.tier == expected_tier
            }
        }
    }
}

/// Result returned by [`CraftSession::apply_step`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepOutcome {
    Progressed,
    Finished(CraftOutcome),
    Cancelled,
}

/// Interactive 60 Hz pure-integer mastery crafting session.
///
/// Serializes strictly as [`CraftSessionReplay`] (config + bounded action log +
/// trailing ticks) and replays deterministically on deserialize so no mutable
/// mid-session counter can ever be forged on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CraftSession {
    pub recipe_id: RecipeId,
    pub status: SessionStatus,
    pub maker_id: Maker,
    pub started_tick: u64,
    pub elapsed_ticks: u32,
    pub dedication_level: u8,
    pub input_purities: InputPurities,
    pub temp_dc: i32,
    pub ambient_dc: i32,
    pub work_progress_bp: u16,
    pub impurity_bp: u16,
    pub process: DisciplineProcess,
    pub streak: u8,
    pub catalyst: Catalyst,
    pub refinement_actions: u8,
    events: SessionEvents,
    trailing_ticks: u16,
    terminal: Option<TerminalAction>,
}

// Serialize ONLY the unforgeable canonical CraftSessionReplay (never mutable
// mid-session counters). Omit default/empty fields ONLY in human-readable JSON;
// always encode every replay field in positional order for binary codecs.
impl Serialize for CraftSession {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.to_replay().serialize(s)
    }
}

impl<'de> Deserialize<'de> for CraftSession {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let replay = CraftSessionReplay::deserialize(d)?;
        Self::from_replay(replay, RulesRegistry::builtin()).map_err(de::Error::custom)
    }
}

/// Map a continuous craft quality (`30..=100`) to the Gate 0B [`Item`]
/// provenance `skill_level` (`0..=5`) so `Item::valid_with_rules` holds.
pub fn quantized_skill_level(craft_quality: u8) -> u8 {
    let clamped = craft_quality.clamp(MIN_CRAFT_QUALITY, MAX_QUALITY);
    ((clamped - MIN_CRAFT_QUALITY) / QUALITY_STRIDE_PER_LEVEL).min(MAX_SKILL_LEVEL)
}

/// Hard anti-laundering ceiling for output purity.
///
/// Zero-purity barter inputs (`mean_input_purity == 0`) with `Catalyst::None`
/// and zero genuine refinement passes (`refinement_actions == 0`) can NEVER
/// exceed [`ANTI_LAUNDERING_BASE_CAP`] (`50`). Genuine refinement passes and
/// catalysts progressively raise the cap up to [`MAX_PURITY`] (`100`).
pub fn anti_laundering_purity_cap(
    mean_input_purity: u8,
    refinement_actions: u8,
    catalyst: Catalyst,
    discipline: CraftDiscipline,
) -> u8 {
    let refine_lift = u16::from(refinement_actions.min(4)) * 7;
    let catalyst_lift = u16::from(catalyst.purity_bonus(discipline));
    let raw = u16::from(mean_input_purity.min(MAX_PURITY))
        .saturating_add(u16::from(ANTI_LAUNDERING_BASE_CAP))
        .saturating_add(refine_lift)
        .saturating_add(catalyst_lift);
    raw.min(u16::from(MAX_PURITY)) as u8
}

/// Normalized dedication progress in basis points (`0..=10_000`) relative to the
/// recipe's discipline `max_level` in `registry`.
fn dedication_bp(dedication_level: u8, recipe: &RecipeDef, registry: &RulesRegistry) -> u16 {
    let max_lv = registry
        .discipline(recipe.discipline)
        .map_or(MAX_SKILL_LEVEL, |d| d.max_level.max(1));
    let clamped = dedication_level.min(max_lv);
    ((u32::from(clamped) * u32::from(BP_SCALE)) / u32::from(max_lv)) as u16
}

fn resolve_recipe(
    recipe_id: RecipeId,
    registry: &RulesRegistry,
) -> Result<&RecipeDef, CraftSessionError> {
    let recipe = registry
        .recipe(recipe_id)
        .ok_or(CraftSessionError::UnknownRecipe)?;
    if recipe.output.recipe().is_none() {
        return Err(CraftSessionError::InvalidRecipe);
    }
    Ok(recipe)
}

fn refine_scrub_bp(discipline: CraftDiscipline, catalyst: Catalyst) -> u16 {
    match discipline {
        CraftDiscipline::Smithing => {
            if catalyst == Catalyst::FluxSalt {
                1_000
            } else {
                700
            }
        }
        CraftDiscipline::Pottery => {
            if catalyst == Catalyst::WoodAshGlaze {
                950
            } else {
                700
            }
        }
        CraftDiscipline::Alchemy => {
            if catalyst == Catalyst::PureSolvent {
                1_050
            } else {
                750
            }
        }
        CraftDiscipline::CookingTea => {
            if catalyst == Catalyst::SpringWater {
                950
            } else {
                650
            }
        }
    }
}

/// Execute the Apprentice / Quick-Craft path.
///
/// Always deterministic, zero RNG bricking, always produces a usable
/// [`QualityTier::Standard`] [`Item`] validated by [`Item::valid_with_rules`],
/// and enforces anti-laundering purity bounds.
pub fn quick_craft(
    config: &CraftSessionConfig,
    registry: &RulesRegistry,
) -> Result<CraftOutcome, CraftSessionError> {
    if !matches!(config.maker_id, Maker::Actor(_)) {
        return Err(CraftSessionError::UnsupportedMaker);
    }
    if !config.input_purities.valid() {
        return Err(CraftSessionError::PurityOutOfRange);
    }
    let recipe = resolve_recipe(config.recipe_id, registry)?;
    let discipline = CraftDiscipline::for_recipe(recipe);
    let ded_bp = dedication_bp(config.dedication_level, recipe, registry);
    let mean_in = config.input_purities.mean();

    let base_purity = (u16::from(mean_in) * 70 + u16::from(recipe.base_purity) * 30) / 100;
    let ded_purity = (u32::from(ded_bp) * 8 / u32::from(BP_SCALE)) as u16;
    let cat_purity = u16::from(config.catalyst.purity_bonus(discipline));
    let cap = anti_laundering_purity_cap(mean_in, 0, config.catalyst, discipline);
    let purity = base_purity
        .saturating_add(ded_purity)
        .saturating_add(cat_purity)
        .min(u16::from(cap)) as u8;

    let ded_quality = (u32::from(ded_bp) * 22 / u32::from(BP_SCALE)) as u16;
    let purity_quality = (u16::from(purity) * 14) / 100;
    let cat_quality = u16::from(config.catalyst.quality_bonus(discipline).min(5));
    let quality = u16::from(MIN_CRAFT_QUALITY)
        .saturating_add(ded_quality)
        .saturating_add(purity_quality)
        .saturating_add(cat_quality)
        .min(u16::from(QUICK_CRAFT_MAX_QUALITY)) as u8;

    let stamp = CraftStamp::new(recipe.id, recipe.discipline, registry);
    let stamped_level = quantized_skill_level(quality);
    // Quick-Craft always emits streak = 0 so Item::provenance.tier() is Standard.
    let item = Item::crafted_stamped(
        recipe.output,
        config.maker_id,
        config.started_tick,
        stamped_level,
        0,
        purity,
        stamp,
    );

    Ok(CraftOutcome {
        mode: CraftMode::QuickCraft,
        item,
        quality,
        purity,
        tier: QualityTier::Standard,
        execution_score_bp: 5_000,
        maker_trait: None,
        catalyst_used: config.catalyst,
        usable_as_dye_mordant: false,
    })
}

impl CraftSession {
    /// Start an interactive 60 Hz mastery crafting session.
    pub fn start(
        config: CraftSessionConfig,
        registry: &RulesRegistry,
    ) -> Result<Self, CraftSessionError> {
        if !matches!(config.maker_id, Maker::Actor(_)) {
            return Err(CraftSessionError::UnsupportedMaker);
        }
        if !config.input_purities.valid() {
            return Err(CraftSessionError::PurityOutOfRange);
        }
        let recipe = resolve_recipe(config.recipe_id, registry)?;
        let discipline = CraftDiscipline::for_recipe(recipe);
        let mean_in = config.input_purities.mean();
        let initial_impurity = BP_SCALE.saturating_sub(u16::from(mean_in) * 100);

        Ok(Self {
            recipe_id: config.recipe_id,
            status: SessionStatus::Active,
            maker_id: config.maker_id,
            started_tick: config.started_tick,
            elapsed_ticks: 0,
            dedication_level: config.dedication_level.min(MAX_DISCIPLINE_LEVEL),
            input_purities: config.input_purities,
            temp_dc: AMBIENT_TEMP_DC,
            ambient_dc: AMBIENT_TEMP_DC,
            work_progress_bp: 0,
            impurity_bp: initial_impurity,
            process: DisciplineProcess::for_discipline(discipline),
            streak: config.streak.min(MAX_STREAK),
            catalyst: config.catalyst,
            refinement_actions: 0,
            events: SessionEvents::default(),
            trailing_ticks: 0,
            terminal: None,
        })
    }

    /// Export the canonical unforgeable replay record for this session.
    pub fn to_replay(&self) -> CraftSessionReplay {
        CraftSessionReplay {
            config: CraftSessionConfig {
                recipe_id: self.recipe_id,
                maker_id: self.maker_id,
                started_tick: self.started_tick,
                dedication_level: self.dedication_level,
                input_purities: self.input_purities,
                streak: self.streak,
                catalyst: self.catalyst,
            },
            events: self.events,
            trailing_ticks: self.trailing_ticks,
            terminal: self.terminal,
        }
    }

    /// Reconstruct a [`CraftSession`] deterministically by replaying every
    /// recorded event from `replay.config` against `registry`.
    pub fn from_replay(
        replay: CraftSessionReplay,
        registry: &RulesRegistry,
    ) -> Result<Self, CraftSessionError> {
        if replay.terminal.is_some() && replay.trailing_ticks != 0 {
            return Err(CraftSessionError::InvalidSessionState);
        }
        let mut total_ticks = u32::from(replay.trailing_ticks);
        if total_ticks > MAX_SESSION_TICKS {
            return Err(CraftSessionError::InvalidSessionState);
        }
        for event in replay.events.as_slice() {
            if matches!(event.step, CraftStep::Finish | CraftStep::Cancel) {
                return Err(CraftSessionError::InvalidSessionState);
            }
            total_ticks = total_ticks.saturating_add(u32::from(event.dt_ticks));
            if total_ticks > MAX_SESSION_TICKS {
                return Err(CraftSessionError::InvalidSessionState);
            }
        }
        if let Some(term) = replay.terminal {
            total_ticks = total_ticks.saturating_add(u32::from(term.dt_ticks));
            if total_ticks > MAX_SESSION_TICKS {
                return Err(CraftSessionError::InvalidSessionState);
            }
        }

        let mut session = Self::start(replay.config, registry)?;
        for &event in replay.events.as_slice() {
            session.tick(event.dt_ticks);
            session.apply_non_terminal_unchecked(event.step, event.option)?;
        }
        if let Some(term) = replay.terminal {
            session.tick(term.dt_ticks);
            match term.kind {
                TerminalKind::Finish => {
                    let _ = session.finish_unchecked(registry)?;
                }
                TerminalKind::Cancel => {
                    session.cancel();
                }
            }
        } else {
            session.tick(replay.trailing_ticks);
        }
        Ok(session)
    }

    /// Decode and replay a bounded JSON [`CraftSessionReplay`] against `registry`.
    pub fn from_json(bytes: &[u8], registry: &RulesRegistry) -> Result<Self, CraftSessionError> {
        if bytes.len() > MAX_SESSION_JSON_BYTES {
            return Err(CraftSessionError::InvalidSessionState);
        }
        let replay: CraftSessionReplay =
            serde_json::from_slice(bytes).map_err(|_| CraftSessionError::InvalidSessionState)?;
        Self::from_replay(replay, registry)
    }

    /// Validate and encode this session's canonical replay log to compact JSON.
    pub fn to_json(&self, registry: &RulesRegistry) -> Result<Vec<u8>, CraftSessionError> {
        if !self.valid(registry) {
            return Err(CraftSessionError::InvalidSessionState);
        }
        serde_json::to_vec(&self.to_replay()).map_err(|_| CraftSessionError::InvalidSessionState)
    }

    /// Recorded non-terminal steps in this session.
    pub fn events(&self) -> &[CraftSessionEvent] {
        self.events.as_slice()
    }

    /// Ticks elapsed since the last recorded step.
    pub fn trailing_ticks(&self) -> u16 {
        self.trailing_ticks
    }

    /// Convenience alias for [`quick_craft`].
    pub fn quick_craft(
        config: &CraftSessionConfig,
        registry: &RulesRegistry,
    ) -> Result<CraftOutcome, CraftSessionError> {
        quick_craft(config, registry)
    }

    pub fn discipline(&self) -> CraftDiscipline {
        self.process.discipline()
    }

    pub fn is_active(&self) -> bool {
        self.status == SessionStatus::Active
    }

    /// Genuine refinement passes recorded in the session's replay log,
    /// capped by `refinement_actions` and `CookingTea::deglaze_count`.
    pub fn verified_refinements(&self) -> u8 {
        let logged = self
            .events
            .as_slice()
            .iter()
            .filter(|e| e.step == CraftStep::Refine)
            .count()
            .min(usize::from(MAX_REFINEMENT_ACTIONS)) as u8;
        let mut verified = logged.min(self.refinement_actions);
        if let DisciplineProcess::CookingTea(state) = self.process {
            verified = verified.min(state.deglaze_count);
        }
        verified
    }

    /// Current anti-laundering purity cap for this session's inputs, catalyst,
    /// and verifiable refinement count.
    pub fn anti_laundering_cap(&self) -> u8 {
        anti_laundering_purity_cap(
            self.input_purities.mean(),
            self.verified_refinements(),
            self.catalyst,
            self.discipline(),
        )
    }

    /// Validate this session against `registry` by deterministically replaying
    /// its canonical action log and asserting exact state equality.
    pub fn valid(&self, registry: &RulesRegistry) -> bool {
        Self::from_replay(self.to_replay(), registry).is_ok_and(|replayed| replayed == *self)
    }

    fn tick_inner(&mut self) {
        if self.elapsed_ticks >= MAX_SESSION_TICKS {
            return;
        }
        self.elapsed_ticks += 1;
        self.trailing_ticks = self.trailing_ticks.saturating_add(1);

        match &mut self.process {
            DisciplineProcess::Smithing(state) => {
                tick_smithing(
                    &mut self.temp_dc,
                    self.ambient_dc,
                    &mut self.impurity_bp,
                    state,
                );
            }
            DisciplineProcess::Pottery(state) => {
                tick_pottery(&mut self.temp_dc, self.ambient_dc, state);
            }
            DisciplineProcess::Alchemy(state) => {
                tick_alchemy(
                    &mut self.temp_dc,
                    self.ambient_dc,
                    &mut self.impurity_bp,
                    state,
                );
            }
            DisciplineProcess::CookingTea(state) => {
                tick_cooking_tea(
                    &mut self.temp_dc,
                    self.ambient_dc,
                    &mut self.impurity_bp,
                    state,
                );
            }
        }
        self.temp_dc = self.temp_dc.clamp(MIN_TEMP_DC, MAX_TEMP_DC);
    }

    /// Advance the 60 Hz pure-integer thermal and physical solver by one tick.
    /// No-op when closed or once [`MAX_SESSION_TICKS`] is reached.
    pub fn tick_one(&mut self) {
        if !self.is_active() {
            return;
        }
        self.tick_inner();
    }

    /// Advance the 60 Hz physical solver by `ticks` fixed ticks.
    /// No-op when closed; caps cleanly at [`MAX_SESSION_TICKS`].
    pub fn tick(&mut self, ticks: u16) {
        if !self.is_active() {
            return;
        }
        let remaining = MAX_SESSION_TICKS.saturating_sub(self.elapsed_ticks);
        let steps = u32::from(ticks).min(remaining);
        for _ in 0..steps {
            self.tick_inner();
        }
    }

    fn apply_non_terminal_unchecked(
        &mut self,
        step: CraftStep,
        option: StepOption,
    ) -> Result<(), CraftSessionError> {
        let event = CraftSessionEvent {
            dt_ticks: self.trailing_ticks,
            step,
            option,
        };
        self.events.push(event)?;
        self.trailing_ticks = 0;
        match step {
            CraftStep::Start => self.apply_start_option(option),
            CraftStep::Work => self.apply_work(option),
            CraftStep::Refine => self.apply_refine(option),
            CraftStep::Temper => self.apply_temper(option),
            CraftStep::Finish | CraftStep::Cancel => {
                return Err(CraftSessionError::InvalidSessionState);
            }
        }
        Ok(())
    }

    /// Apply a frozen [`CraftStep`] with an optional discipline parameter.
    pub fn apply_step(
        &mut self,
        step: CraftStep,
        option: StepOption,
        registry: &RulesRegistry,
    ) -> Result<StepOutcome, CraftSessionError> {
        if !self.is_active() {
            return Err(CraftSessionError::SessionClosed);
        }
        if !self.valid(registry) {
            return Err(CraftSessionError::InvalidSessionState);
        }
        match step {
            CraftStep::Start | CraftStep::Work | CraftStep::Refine | CraftStep::Temper => {
                self.apply_non_terminal_unchecked(step, option)?;
                Ok(StepOutcome::Progressed)
            }
            CraftStep::Finish => {
                let outcome = self.finish_unchecked(registry)?;
                Ok(StepOutcome::Finished(outcome))
            }
            CraftStep::Cancel => {
                self.cancel();
                Ok(StepOutcome::Cancelled)
            }
        }
    }

    /// Cancel an active session cleanly, recording the terminal event.
    pub fn cancel(&mut self) {
        if self.is_active() {
            self.terminal = Some(TerminalAction {
                dt_ticks: self.trailing_ticks,
                kind: TerminalKind::Cancel,
            });
            self.trailing_ticks = 0;
            self.status = SessionStatus::Cancelled;
        }
    }

    /// Complete the active session and emit a valid stamped [`Item`].
    ///
    /// Zero-bricking guarantee: for any valid active session, `finish` always
    /// succeeds (even when `events.len() == MAX_SESSION_EVENTS`) and yields an
    /// [`Item`] passing [`Item::valid_with_rules`].
    pub fn finish(&mut self, registry: &RulesRegistry) -> Result<CraftOutcome, CraftSessionError> {
        if !self.is_active() {
            return Err(CraftSessionError::SessionClosed);
        }
        if !self.valid(registry) {
            return Err(CraftSessionError::InvalidSessionState);
        }
        self.finish_unchecked(registry)
    }

    fn finish_unchecked(
        &mut self,
        registry: &RulesRegistry,
    ) -> Result<CraftOutcome, CraftSessionError> {
        let recipe = resolve_recipe(self.recipe_id, registry)?;
        let execution_score_bp = self.execution_score_bp();
        let purity = self.compute_purity(recipe, registry, execution_score_bp);
        let quality = self.compute_quality(recipe, registry, execution_score_bp, purity);
        let maker_trait = self.evaluate_maker_trait(quality, purity);

        let tier = if quality >= 96 && purity >= 90 && maker_trait.is_some() {
            QualityTier::Legendary
        } else if quality >= MAKER_TRAIT_MIN_QUALITY {
            QualityTier::Masterwork
        } else {
            QualityTier::Standard
        };

        let usable_as_dye_mordant = match self.process {
            DisciplineProcess::CookingTea(state) => state.usable_as_dye_mordant(),
            _ => false,
        };

        let tick_crafted = self
            .started_tick
            .saturating_add(u64::from(self.elapsed_ticks));
        let stamp = CraftStamp::new(recipe.id, recipe.discipline, registry);
        let stamped_level = quantized_skill_level(quality);
        let item = Item::crafted_stamped(
            recipe.output,
            self.maker_id,
            tick_crafted,
            stamped_level,
            self.streak.min(MAX_STREAK),
            purity,
            stamp,
        );

        self.terminal = Some(TerminalAction {
            dt_ticks: self.trailing_ticks,
            kind: TerminalKind::Finish,
        });
        self.trailing_ticks = 0;
        self.status = SessionStatus::Finished;

        Ok(CraftOutcome {
            mode: CraftMode::Mastery,
            item,
            quality,
            purity,
            tier,
            execution_score_bp,
            maker_trait,
            catalyst_used: self.catalyst,
            usable_as_dye_mordant,
        })
    }

    /// Preview current discipline execution score (`0..=10_000 bp`).
    pub fn execution_score_bp(&self) -> u16 {
        match self.process {
            DisciplineProcess::Smithing(s) => score_smithing(self.work_progress_bp, &s),
            DisciplineProcess::Pottery(s) => score_pottery(&s),
            DisciplineProcess::Alchemy(s) => score_alchemy(&s),
            DisciplineProcess::CookingTea(s) => score_cooking_tea(&s),
        }
    }

    /// Preview deterministic output `(quality, purity)` if finished right now,
    /// validating the replay log once instead of twice.
    pub fn previews(&self, registry: &RulesRegistry) -> Option<(u8, u8)> {
        if !self.valid(registry) {
            return None;
        }
        let recipe = registry.recipe(self.recipe_id)?;
        let exec = self.execution_score_bp();
        let purity = self.compute_purity(recipe, registry, exec);
        let quality = self.compute_quality(recipe, registry, exec, purity);
        Some((quality, purity))
    }

    /// Preview deterministic output purity (`0..=100`) if finished right now.
    pub fn purity_preview(&self, registry: &RulesRegistry) -> Option<u8> {
        if !self.valid(registry) {
            return None;
        }
        let recipe = registry.recipe(self.recipe_id)?;
        let exec = self.execution_score_bp();
        Some(self.compute_purity(recipe, registry, exec))
    }

    /// Preview deterministic output quality (`30..=100`) if finished right now.
    pub fn quality_preview(&self, registry: &RulesRegistry) -> Option<u8> {
        self.previews(registry).map(|(quality, _)| quality)
    }

    fn apply_start_option(&mut self, option: StepOption) {
        match (&mut self.process, option) {
            (DisciplineProcess::Pottery(s), StepOption::KilnAtmosphere(atm)) => {
                s.atmosphere = atm;
            }
            (DisciplineProcess::Alchemy(s), StepOption::Solvent(sol)) => {
                s.solvent = sol;
            }
            (DisciplineProcess::CookingTea(s), StepOption::CulinaryFocus(focus)) => {
                s.focus = focus;
            }
            (DisciplineProcess::Smithing(s), StepOption::Quench(medium)) => {
                s.quench_medium = Some(medium);
            }
            _ => {}
        }
    }

    fn apply_work(&mut self, option: StepOption) {
        match &mut self.process {
            DisciplineProcess::Smithing(s) => {
                s.quenching = false;
                let heat_gain = if self.catalyst == Catalyst::RefinedCharcoal {
                    1_750
                } else {
                    1_650
                };
                self.temp_dc = match option {
                    StepOption::TargetTempDc(target) => {
                        let clamped = target.clamp(AMBIENT_TEMP_DC, 12_000);
                        step_toward(self.temp_dc, clamped, heat_gain)
                    }
                    _ => (self.temp_dc.saturating_add(heat_gain)).min(12_000),
                };
                let progress_gain = if self.temp_dc >= SMITH_EUTECTOID_DC {
                    2_200
                } else {
                    700
                };
                self.work_progress_bp = self
                    .work_progress_bp
                    .saturating_add(progress_gain)
                    .min(BP_SCALE);
            }
            DisciplineProcess::Pottery(s) => {
                if !s.firing && s.centering_bp < BP_SCALE {
                    s.centering_bp = s.centering_bp.saturating_add(2_600).min(BP_SCALE);
                    s.wall_uniformity_bp = s.wall_uniformity_bp.saturating_add(2_400).min(BP_SCALE);
                    self.work_progress_bp =
                        ((u32::from(s.centering_bp) + u32::from(s.wall_uniformity_bp)) / 2) as u16;
                } else {
                    s.firing = true;
                    let heat_gain = if self.catalyst == Catalyst::RefinedCharcoal {
                        2_550
                    } else {
                        2_400
                    };
                    self.temp_dc = match option {
                        StepOption::TargetTempDc(target) => {
                            let clamped = target.clamp(AMBIENT_TEMP_DC, 13_500);
                            step_toward(self.temp_dc, clamped, heat_gain)
                        }
                        _ => (self.temp_dc.saturating_add(heat_gain)).min(13_500),
                    };
                }
            }
            DisciplineProcess::Alchemy(s) => {
                if let StepOption::Solvent(sol) = option {
                    s.solvent = sol;
                }
                self.temp_dc = match option {
                    StepOption::TargetTempDc(target) => {
                        let clamped = target.clamp(AMBIENT_TEMP_DC, 1_250);
                        step_toward(self.temp_dc, clamped, 260)
                    }
                    _ => (self.temp_dc.saturating_add(220)).min(1_250),
                };
                self.work_progress_bp = self.work_progress_bp.saturating_add(1_500).min(BP_SCALE);
            }
            DisciplineProcess::CookingTea(s) => {
                if let StepOption::CulinaryFocus(focus) = option {
                    s.focus = focus;
                }
                match s.focus {
                    CulinaryFocus::RationSear => {
                        if self.temp_dc < WATER_BOIL_DC {
                            let next = self.temp_dc.saturating_add(350);
                            self.temp_dc = if s.moisture_bp > COOK_EVAP_MOISTURE_FLOOR_BP {
                                next.min(WATER_BOIL_DC)
                            } else {
                                next.min(2_400)
                            };
                        } else if s.moisture_bp > COOK_EVAP_MOISTURE_FLOOR_BP {
                            // Water-activity evaporative plateau at 100.0 C.
                            s.moisture_bp = s.moisture_bp.saturating_sub(1_800);
                            self.temp_dc = WATER_BOIL_DC;
                        } else {
                            self.temp_dc = (self.temp_dc.saturating_add(300)).min(2_400);
                        }
                    }
                    CulinaryFocus::TeaInfusion => {
                        let target = match option {
                            StepOption::TargetTempDc(t) => t.clamp(AMBIENT_TEMP_DC, 1_050),
                            _ => 780,
                        };
                        self.temp_dc = step_toward(self.temp_dc, target, 240);
                        s.moisture_bp = s.moisture_bp.max(4_000);
                    }
                }
                self.work_progress_bp = self.work_progress_bp.saturating_add(1_200).min(BP_SCALE);
            }
        }
        self.temp_dc = self.temp_dc.clamp(MIN_TEMP_DC, MAX_TEMP_DC);
    }

    fn apply_refine(&mut self, option: StepOption) {
        self.refinement_actions = self
            .refinement_actions
            .saturating_add(1)
            .min(MAX_REFINEMENT_ACTIONS);
        let scrub = refine_scrub_bp(self.discipline(), self.catalyst);

        match &mut self.process {
            DisciplineProcess::Smithing(s) => {
                s.quenching = false;
                self.impurity_bp = self.impurity_bp.saturating_sub(scrub);
                s.grain_coarsening_bp = s.grain_coarsening_bp.saturating_sub(2_000);
                // Re-heat recovery for over-tempered blades (zero-bricking).
                if s.temper_color == TemperColor::OverTemperedGrey {
                    s.reheated_after_overtemper = true;
                    self.temp_dc = step_toward(self.temp_dc, 8_400, 2_400);
                } else if self.temp_dc > SMITH_AUSTENITE_MAX_DC {
                    self.temp_dc = step_toward(self.temp_dc, 8_500, 1_200);
                } else if self.temp_dc < SMITH_AUSTENITE_MIN_DC && s.martensite_bp == 0 {
                    self.temp_dc = step_toward(self.temp_dc, 8_400, 1_400);
                }
            }
            DisciplineProcess::Pottery(s) => {
                s.atmosphere = match option {
                    StepOption::KilnAtmosphere(atm) => atm,
                    _ => s.atmosphere.next(),
                };
                self.impurity_bp = self.impurity_bp.saturating_sub(scrub);
                if !s.firing {
                    s.wall_uniformity_bp = s.wall_uniformity_bp.saturating_add(800).min(BP_SCALE);
                }
            }
            DisciplineProcess::Alchemy(s) => {
                if let StepOption::Solvent(sol) = option {
                    s.solvent = sol;
                }
                let (sweet_min, sweet_max, _) = s.solvent.temp_band_dc();
                let target = (sweet_min + sweet_max) / 2;
                if self.temp_dc > sweet_max {
                    self.temp_dc = step_toward(self.temp_dc, target, 220);
                }
                self.impurity_bp = self.impurity_bp.saturating_sub(scrub);
                s.scorch_load_bp = s.scorch_load_bp.saturating_sub(600);
            }
            DisciplineProcess::CookingTea(s) => {
                if let StepOption::CulinaryFocus(focus) = option {
                    s.focus = focus;
                }
                // Deglaze anti-char brake: splash liquid, drop temp to 100 C, lift fond.
                let splash = if self.catalyst == Catalyst::SpringWater {
                    3_000
                } else {
                    2_500
                };
                s.moisture_bp = s.moisture_bp.saturating_add(splash).min(BP_SCALE);
                if self.temp_dc > WATER_BOIL_DC {
                    self.temp_dc = WATER_BOIL_DC + (self.temp_dc - WATER_BOIL_DC) / 4;
                } else {
                    self.temp_dc = step_toward(self.temp_dc, 780, 140);
                }
                let lifted = s.char_bp.min(1_200);
                s.char_bp = s.char_bp.saturating_sub(lifted);
                if self.temp_dc >= 950 {
                    s.maillard_bp = s.maillard_bp.saturating_add(450 + lifted / 3).min(BP_SCALE);
                }
                s.deglaze_count = s.deglaze_count.saturating_add(1);
                self.impurity_bp = self.impurity_bp.saturating_sub(scrub);
            }
        }
        self.temp_dc = self.temp_dc.clamp(MIN_TEMP_DC, MAX_TEMP_DC);
    }

    fn apply_temper(&mut self, option: StepOption) {
        match &mut self.process {
            DisciplineProcess::Smithing(s) => {
                if self.temp_dc >= SMITH_QUENCH_START_MIN_DC {
                    let medium = match option {
                        StepOption::Quench(m) => m,
                        _ => s.quench_medium.unwrap_or(QuenchMedium::EmulsionOil),
                    };
                    s.quench_medium = Some(medium);
                    s.quenching = true;
                } else if s.martensite_bp > 0 {
                    // Oxide temper reheating in 200-320 C band.
                    s.quenching = false;
                    self.temp_dc = match option {
                        StepOption::TargetTempDc(target) => {
                            let clamped = target.clamp(AMBIENT_TEMP_DC, 4_500);
                            step_toward(self.temp_dc, clamped, 600)
                        }
                        _ => (self.temp_dc.saturating_add(550)).min(4_500),
                    };
                    update_smithing_temper(self.temp_dc, s, 400);
                } else {
                    // Gentle warm-up if tempering invoked before heating.
                    s.quenching = false;
                    self.temp_dc = (self.temp_dc.saturating_add(400)).min(SMITH_TEMPER_BLUE_MAX_DC);
                }
            }
            DisciplineProcess::Pottery(s) => {
                if let StepOption::KilnAtmosphere(atm) = option {
                    s.atmosphere = atm;
                }
                s.firing = true;
                // Hold/guide kiln toward Cone 10 stoneware glaze vitrification (1240 C).
                self.temp_dc = step_toward(self.temp_dc, 12_400, 1_200);
                if self.catalyst == Catalyst::WoodAshGlaze
                    && s.atmosphere == KilnAtmosphere::Reducing
                {
                    s.fe_reduction_bp = s.fe_reduction_bp.saturating_add(400).min(BP_SCALE);
                }
                update_pottery_derived(s);
            }
            DisciplineProcess::Alchemy(s) => {
                // Cold clarification & airtight sealing.
                self.temp_dc = step_toward(self.temp_dc, self.ambient_dc, 320);
                if self.temp_dc <= 450 {
                    let bonus = if self.catalyst == Catalyst::PureSolvent {
                        4_000
                    } else {
                        3_500
                    };
                    s.sealed_bp = s.sealed_bp.saturating_add(bonus).min(BP_SCALE);
                }
            }
            DisciplineProcess::CookingTea(s) => {
                let switching_to_tea = s.focus != CulinaryFocus::TeaInfusion;
                s.focus = match option {
                    StepOption::CulinaryFocus(focus) => focus,
                    _ => CulinaryFocus::TeaInfusion,
                };
                s.moisture_bp = s.moisture_bp.max(4_000);
                let target = match option {
                    StepOption::TargetTempDc(t) => t.clamp(AMBIENT_TEMP_DC, 1_050),
                    _ => 780,
                };
                let max_step = if switching_to_tea { 600 } else { 320 };
                self.temp_dc = step_toward(self.temp_dc, target, max_step);
                // Perform a focused steep pulse.
                step_tea_kinetics(self.temp_dc, s, 10);
            }
        }
        self.temp_dc = self.temp_dc.clamp(MIN_TEMP_DC, MAX_TEMP_DC);
    }

    fn compute_purity(
        &self,
        recipe: &RecipeDef,
        registry: &RulesRegistry,
        execution_score_bp: u16,
    ) -> u8 {
        let discipline = self.discipline();
        let mean_in = self.input_purities.mean();
        let ded_bp = dedication_bp(self.dedication_level, recipe, registry);

        let base_purity = (u16::from(mean_in) * 70 + u16::from(recipe.base_purity) * 30) / 100;
        let ded_bonus = (u32::from(ded_bp) * 10 / u32::from(BP_SCALE)) as i32;
        let cat_bonus = i32::from(self.catalyst.purity_bonus(discipline));
        let refine_bonus = i32::from(self.verified_refinements().min(4)) * 7;

        // Clean execution adds up to +15; high residual impurity/scorch penalizes.
        let exec_bonus = (i32::from(execution_score_bp) * 15) / i32::from(BP_SCALE);
        let scorch_penalty = match self.process {
            DisciplineProcess::Alchemy(s) => {
                (i32::from(s.scorch_load_bp) * 25) / i32::from(BP_SCALE)
            }
            DisciplineProcess::CookingTea(s) => (i32::from(s.char_bp) * 25) / i32::from(BP_SCALE),
            DisciplineProcess::Smithing(s) => {
                (i32::from(s.grain_coarsening_bp) * 12) / i32::from(BP_SCALE)
            }
            DisciplineProcess::Pottery(s) => {
                if s.cone == OrtonCone::OverFiredBlister {
                    8
                } else {
                    0
                }
            }
        };
        let extra_impurity_penalty = {
            let initial_imp = BP_SCALE.saturating_sub(u16::from(mean_in) * 100);
            let added_imp = self.impurity_bp.saturating_sub(initial_imp);
            (i32::from(added_imp) * 20) / i32::from(BP_SCALE)
        };

        let raw = i32::from(base_purity)
            .saturating_add(ded_bonus)
            .saturating_add(cat_bonus)
            .saturating_add(refine_bonus)
            .saturating_add(exec_bonus)
            .saturating_sub(scorch_penalty)
            .saturating_sub(extra_impurity_penalty);

        let cap = i32::from(self.anti_laundering_cap());
        raw.clamp(0, cap) as u8
    }

    fn compute_quality(
        &self,
        recipe: &RecipeDef,
        registry: &RulesRegistry,
        execution_score_bp: u16,
        purity: u8,
    ) -> u8 {
        let discipline = self.discipline();
        let ded_bp = dedication_bp(self.dedication_level, recipe, registry);

        let exec_part = (u32::from(execution_score_bp) * 44 / u32::from(BP_SCALE)) as u16;
        let ded_part = (u32::from(ded_bp) * 14 / u32::from(BP_SCALE)) as u16;
        let purity_part = (u16::from(purity) * 12) / 100;
        let cat_part = u16::from(self.catalyst.quality_bonus(discipline));

        u16::from(MIN_CRAFT_QUALITY)
            .saturating_add(exec_part)
            .saturating_add(ded_part)
            .saturating_add(purity_part)
            .saturating_add(cat_part)
            .clamp(u16::from(MIN_CRAFT_QUALITY), u16::from(MAX_QUALITY)) as u8
    }

    fn evaluate_maker_trait(&self, quality: u8, purity: u8) -> Option<MakerTrait> {
        if quality < MAKER_TRAIT_MIN_QUALITY || purity < MAKER_TRAIT_MIN_PURITY {
            return None;
        }
        match self.process {
            DisciplineProcess::Smithing(s) => {
                if s.martensite_bp >= 6_500
                    && matches!(
                        s.temper_color,
                        TemperColor::PaleStraw | TemperColor::Purple | TemperColor::SpringBlue
                    )
                {
                    Some(MakerTrait::MasterworkTemper)
                } else {
                    None
                }
            }
            DisciplineProcess::Pottery(s) => {
                if s.cone == OrtonCone::StonewareCone10
                    && matches!(s.glaze, GlazeFinish::Celadon | GlazeFinish::Oxblood)
                {
                    Some(MakerTrait::HeirloomVessel)
                } else {
                    None
                }
            }
            DisciplineProcess::Alchemy(s) => {
                if s.sealed_bp >= 7_000 && s.volatile_aromatics_bp >= 7_000 {
                    Some(MakerTrait::AirtightSeal)
                } else {
                    None
                }
            }
            DisciplineProcess::CookingTea(s) => {
                if s.char_bp <= 1_000
                    && s.tea_profile != TeaProfile::AstringentMordant
                    && (s.maillard_bp.saturating_add(s.caramel_bp) >= 6_500
                        || s.tea_profile == TeaProfile::BalancedUmami)
                {
                    Some(MakerTrait::ClearInfusion)
                } else {
                    None
                }
            }
        }
    }
}

/// Move `current` toward `target` by at most `max_delta`.
fn step_toward(current: i32, target: i32, max_delta: i32) -> i32 {
    let step = max_delta.max(0);
    if current < target {
        current.saturating_add(step).min(target)
    } else if current > target {
        current.saturating_sub(step).max(target)
    } else {
        current
    }
}

/// Pure-integer Newton cooling toward `ambient_dc` without integer-division stalls.
fn cool_toward_ambient(temp_dc: i32, ambient_dc: i32, divisor: i32) -> i32 {
    let div = divisor.max(1);
    if temp_dc > ambient_dc {
        let diff = temp_dc.saturating_sub(ambient_dc);
        let delta = (diff / div).max(1);
        temp_dc.saturating_sub(delta).max(ambient_dc)
    } else if temp_dc < ambient_dc {
        let diff = ambient_dc.saturating_sub(temp_dc);
        let delta = (diff / div).max(1);
        temp_dc.saturating_add(delta).min(ambient_dc)
    } else {
        temp_dc
    }
}

fn tick_smithing(
    temp_dc: &mut i32,
    ambient_dc: i32,
    impurity_bp: &mut u16,
    state: &mut SmithingState,
) {
    // 1. Cooling step (quench vs ambient).
    if state.quenching {
        if let Some(medium) = state.quench_medium {
            let cool = medium.cooling_dc_per_tick();
            *temp_dc = temp_dc.saturating_sub(cool).max(ambient_dc);
            if *temp_dc <= SMITH_MARTENSITE_FINISH_DC {
                state.quenching = false;
            }
        } else {
            state.quenching = false;
        }
    } else {
        *temp_dc = cool_toward_ambient(*temp_dc, ambient_dc, 360);
    }

    // 2. Austenitization above eutectoid A1 (727 C).
    if *temp_dc >= SMITH_EUTECTOID_DC {
        let mut budget: u16 = 500;
        let from_pearlite = state.pearlite_bp.min(budget);
        state.pearlite_bp -= from_pearlite;
        state.austenite_bp = state.austenite_bp.saturating_add(from_pearlite);
        budget -= from_pearlite;

        let from_bainite = state.bainite_bp.min(budget);
        state.bainite_bp -= from_bainite;
        state.austenite_bp = state.austenite_bp.saturating_add(from_bainite);
        budget -= from_bainite;

        let from_martensite = state.martensite_bp.min(budget);
        state.martensite_bp -= from_martensite;
        state.austenite_bp = state.austenite_bp.saturating_add(from_martensite);

        // Re-austenitizing clears prior quench/temper history.
        if state.austenite_bp >= 5_000 {
            state.temper_color = TemperColor::None;
            state.temper_soak_bp = 0;
            state.quench_stress_bp = state.quench_stress_bp.saturating_sub(500);
        }
        if *temp_dc > SMITH_COARSEN_DC {
            let excess = (*temp_dc - SMITH_COARSEN_DC) as u32;
            let coarsen = (excess / 35).clamp(1, 250) as u16;
            state.grain_coarsening_bp = state
                .grain_coarsening_bp
                .saturating_add(coarsen)
                .min(BP_SCALE);
            *impurity_bp = impurity_bp.saturating_add(coarsen / 4).min(BP_SCALE);
        }
        return;
    }

    // 3. Scheil TTT phase transformation while austenite remains.
    if state.austenite_bp > 0 {
        if (SMITH_PEARLITE_NOSE_MIN_DC..=SMITH_PEARLITE_NOSE_MAX_DC).contains(temp_dc) {
            let dist = (*temp_dc - SMITH_PEARLITE_NOSE_PEAK_DC).abs();
            let rate = (10 + ((1_000 - dist.min(1_000)) * 45) / 1_000) as u16;
            let delta = state.austenite_bp.min(rate);
            state.austenite_bp -= delta;
            state.pearlite_bp = state.pearlite_bp.saturating_add(delta);
        } else if (SMITH_BAINITE_NOSE_MIN_DC..SMITH_PEARLITE_NOSE_MIN_DC).contains(temp_dc) {
            let dist = (*temp_dc - SMITH_BAINITE_NOSE_PEAK_DC).abs();
            let rate = (10 + ((1_000 - dist.min(1_000)) * 35) / 1_000) as u16;
            let delta = state.austenite_bp.min(rate);
            state.austenite_bp -= delta;
            state.bainite_bp = state.bainite_bp.saturating_add(delta);
        } else if *temp_dc < SMITH_MARTENSITE_START_DC {
            // Athermal Koistinen-Marburger linear integer approximation from Ms to Mf.
            let span = SMITH_MARTENSITE_START_DC - SMITH_MARTENSITE_FINISH_DC;
            let progress = (SMITH_MARTENSITE_START_DC - (*temp_dc).max(SMITH_MARTENSITE_FINISH_DC))
                .clamp(0, span);
            let target_transformed =
                ((i64::from(state.austenite_bp) * i64::from(progress)) / i64::from(span)) as u16;
            let delta = if *temp_dc <= SMITH_MARTENSITE_FINISH_DC {
                state.austenite_bp
            } else {
                target_transformed.max(state.austenite_bp.min(250))
            };
            state.austenite_bp -= delta;
            state.martensite_bp = state.martensite_bp.saturating_add(delta);
            if delta > 0
                && let Some(medium) = state.quench_medium
            {
                state.quench_stress_bp = state
                    .quench_stress_bp
                    .saturating_add(medium.martensite_stress_per_tick())
                    .min(BP_SCALE);
            }
        }
    }

    // 4. Oxide temper-color evolution when reheating quenched martensite (not quenching).
    if !state.quenching && state.martensite_bp > 0 && *temp_dc >= SMITH_TEMPER_MIN_DC {
        update_smithing_temper(*temp_dc, state, 250);
    }
}

fn update_smithing_temper(temp_dc: i32, state: &mut SmithingState, soak_delta: u16) {
    let band = TemperColor::for_temp_dc(temp_dc);
    if band.rank() > state.temper_color.rank() {
        state.temper_color = band;
    }
    if (SMITH_TEMPER_MIN_DC..=SMITH_TEMPER_BLUE_MAX_DC).contains(&temp_dc) {
        state.temper_soak_bp = state
            .temper_soak_bp
            .saturating_add(soak_delta)
            .min(BP_SCALE);
        state.quench_stress_bp = state.quench_stress_bp.saturating_sub(140);
    } else if temp_dc > SMITH_TEMPER_BLUE_MAX_DC && temp_dc < SMITH_EUTECTOID_DC {
        state.temper_color = TemperColor::OverTemperedGrey;
        let soften = state.martensite_bp.min(60);
        state.martensite_bp -= soften;
        state.pearlite_bp = state.pearlite_bp.saturating_add(soften);
        state.quench_stress_bp = state.quench_stress_bp.saturating_sub(200);
    }
}

fn score_smithing(work_progress_bp: u16, state: &SmithingState) -> u16 {
    let work_part = (u32::from(work_progress_bp) * 2_500 / u32::from(BP_SCALE)) as u16;
    let martensite_part = (u32::from(state.martensite_bp.min(8_200)) * 3_500 / 8_200) as u16;
    let temper_part = match state.temper_color {
        TemperColor::PaleStraw | TemperColor::Purple => {
            2_500 + ((u32::from(state.temper_soak_bp.min(4_000)) * 1_500) / 4_000) as u16
        }
        TemperColor::SpringBlue => {
            2_200 + ((u32::from(state.temper_soak_bp.min(4_000)) * 1_200) / 4_000) as u16
        }
        TemperColor::None => {
            if state.martensite_bp > 0 {
                1_200
            } else {
                400
            }
        }
        TemperColor::OverTemperedGrey => 1_400,
    };
    let stress_penalty = state.quench_stress_bp / 4;
    let grain_penalty = state.grain_coarsening_bp / 5;
    work_part
        .saturating_add(martensite_part)
        .saturating_add(temper_part)
        .saturating_sub(stress_penalty)
        .saturating_sub(grain_penalty)
        .min(BP_SCALE)
}

fn tick_pottery(temp_dc: &mut i32, ambient_dc: i32, state: &mut PotteryState) {
    if state.firing {
        *temp_dc = cool_toward_ambient(*temp_dc, ambient_dc, 1_500);
    } else {
        *temp_dc = cool_toward_ambient(*temp_dc, ambient_dc, 360);
    }

    if *temp_dc > POTTERY_SINTER_ONSET_DC {
        let excess = (*temp_dc - POTTERY_SINTER_ONSET_DC) as u32;
        let delta_hw = (excess.saturating_mul(excess) / 800_000)
            .saturating_add(excess / 800)
            .max(1);
        state.heat_work = state.heat_work.saturating_add(delta_hw).min(MAX_HEAT_WORK);
    }

    if (POTTERY_REDOX_MIN_DC..=POTTERY_REDOX_MAX_DC).contains(temp_dc) {
        match state.atmosphere {
            KilnAtmosphere::Reducing => {
                state.fe_reduction_bp = state.fe_reduction_bp.saturating_add(85).min(BP_SCALE);
            }
            KilnAtmosphere::Oxidizing => {
                state.fe_reduction_bp = state.fe_reduction_bp.saturating_sub(60);
            }
            KilnAtmosphere::Neutral => {}
        }
    }

    update_pottery_derived(state);
}

fn expected_glaze(cone: OrtonCone, fe_reduction_bp: u16) -> GlazeFinish {
    match cone {
        OrtonCone::Unfired | OrtonCone::BisqueCone06 => GlazeFinish::RawEarthenware,
        OrtonCone::MidFireCone6 | OrtonCone::StonewareCone10 | OrtonCone::OverFiredBlister => {
            if fe_reduction_bp >= 7_500 {
                GlazeFinish::Oxblood
            } else if fe_reduction_bp >= 3_500 {
                GlazeFinish::Celadon
            } else {
                GlazeFinish::ClearOxidized
            }
        }
    }
}

fn update_pottery_derived(state: &mut PotteryState) {
    state.cone = OrtonCone::from_heat_work(state.heat_work);
    state.glaze = expected_glaze(state.cone, state.fe_reduction_bp);
}

fn score_pottery(state: &PotteryState) -> u16 {
    let shaping = ((u32::from(state.centering_bp) + u32::from(state.wall_uniformity_bp)) * 1_500
        / u32::from(BP_SCALE)) as u16;
    let cone_part = match state.cone {
        OrtonCone::StonewareCone10 => 4_500,
        OrtonCone::MidFireCone6 => 3_200,
        OrtonCone::OverFiredBlister => 2_600,
        OrtonCone::BisqueCone06 => 1_800,
        OrtonCone::Unfired => 600,
    };
    let glaze_part = match state.glaze {
        GlazeFinish::Celadon | GlazeFinish::Oxblood => 2_500,
        GlazeFinish::ClearOxidized => 1_700,
        GlazeFinish::RawEarthenware => 500,
    };
    shaping
        .saturating_add(cone_part)
        .saturating_add(glaze_part)
        .min(BP_SCALE)
}

fn tick_alchemy(
    temp_dc: &mut i32,
    ambient_dc: i32,
    impurity_bp: &mut u16,
    state: &mut AlchemyState,
) {
    *temp_dc = cool_toward_ambient(*temp_dc, ambient_dc, 220);
    let (sweet_min, sweet_max, scorch_dc) = state.solvent.temp_band_dc();

    if (*temp_dc >= sweet_min) && (*temp_dc <= sweet_max) {
        let rate = state.solvent.extraction_rate_bp();
        state.extracted_potency_bp = state
            .extracted_potency_bp
            .saturating_add(rate)
            .min(BP_SCALE);
    } else if *temp_dc >= 300 && *temp_dc < sweet_min {
        state.extracted_potency_bp = state.extracted_potency_bp.saturating_add(25).min(BP_SCALE);
    } else if *temp_dc > sweet_max && *temp_dc <= scorch_dc {
        state.extracted_potency_bp = state.extracted_potency_bp.saturating_add(40).min(BP_SCALE);
        state.volatile_aromatics_bp = state.volatile_aromatics_bp.saturating_sub(65);
    } else if *temp_dc > scorch_dc {
        state.volatile_aromatics_bp = state.volatile_aromatics_bp.saturating_sub(140);
        state.scorch_load_bp = state.scorch_load_bp.saturating_add(120).min(BP_SCALE);
        *impurity_bp = impurity_bp.saturating_add(90).min(BP_SCALE);
    }
}

fn score_alchemy(state: &AlchemyState) -> u16 {
    let potency = (u32::from(state.extracted_potency_bp) * 4_500 / u32::from(BP_SCALE)) as u16;
    let volatiles = (u32::from(state.volatile_aromatics_bp) * 3_000 / u32::from(BP_SCALE)) as u16;
    let seal = (u32::from(state.sealed_bp) * 2_500 / u32::from(BP_SCALE)) as u16;
    let scorch_pen = (u32::from(state.scorch_load_bp) * 3_500 / u32::from(BP_SCALE)) as u16;
    potency
        .saturating_add(volatiles)
        .saturating_add(seal)
        .saturating_sub(scorch_pen)
        .min(BP_SCALE)
}

fn tick_cooking_tea(
    temp_dc: &mut i32,
    ambient_dc: i32,
    impurity_bp: &mut u16,
    state: &mut CookingTeaState,
) {
    // High specific heat capacity of water slows cooling when wet/steeping.
    let cool_div = if state.moisture_bp >= TEA_MIN_MOISTURE_BP {
        450
    } else {
        200
    };
    *temp_dc = cool_toward_ambient(*temp_dc, ambient_dc, cool_div);

    // Water-activity evaporative plateau at 100.0 C (1_000 dc).
    if *temp_dc >= WATER_BOIL_DC && state.moisture_bp > COOK_EVAP_MOISTURE_FLOOR_BP {
        state.moisture_bp = state.moisture_bp.saturating_sub(45);
        *temp_dc = WATER_BOIL_DC;
    } else if state.moisture_bp <= COOK_EVAP_MOISTURE_FLOOR_BP {
        if (COOK_MAILLARD_MIN_DC..=COOK_MAILLARD_MAX_DC).contains(temp_dc) {
            state.maillard_bp = state.maillard_bp.saturating_add(140).min(BP_SCALE);
            state.moisture_bp = state.moisture_bp.saturating_sub(10);
        } else if *temp_dc > COOK_MAILLARD_MAX_DC && *temp_dc <= COOK_CARAMEL_MAX_DC {
            state.caramel_bp = state.caramel_bp.saturating_add(140).min(BP_SCALE);
            state.maillard_bp = state.maillard_bp.saturating_add(40).min(BP_SCALE);
            state.moisture_bp = state.moisture_bp.saturating_sub(15);
        } else if *temp_dc > COOK_CARAMEL_MAX_DC {
            state.char_bp = state.char_bp.saturating_add(150).min(BP_SCALE);
            *impurity_bp = impurity_bp.saturating_add(90).min(BP_SCALE);
        }
    }

    // Tea steep kinetics run only while infusing tea in warm liquid.
    if state.focus == CulinaryFocus::TeaInfusion
        && (TEA_STEEP_MIN_DC..=TEA_STEEP_MAX_DC).contains(temp_dc)
        && state.moisture_bp >= TEA_MIN_MOISTURE_BP
    {
        step_tea_kinetics(*temp_dc, state, 1);
    }
}

fn expected_tea_profile(theanine_bp: u16, egcg_bp: u16, steep_ticks: u32) -> TeaProfile {
    if (egcg_bp > 6_500 && egcg_bp > theanine_bp.saturating_add(1_500))
        || (egcg_bp >= 9_000 && steep_ticks >= 150)
    {
        TeaProfile::AstringentMordant
    } else if theanine_bp >= 5_500 && egcg_bp <= theanine_bp {
        TeaProfile::BalancedUmami
    } else if theanine_bp >= 3_500 || egcg_bp >= 3_500 {
        TeaProfile::FullBodied
    } else {
        TeaProfile::Delicate
    }
}

fn step_tea_kinetics(temp_dc: i32, state: &mut CookingTeaState, ticks: u16) {
    if !(TEA_STEEP_MIN_DC..=TEA_STEEP_MAX_DC).contains(&temp_dc)
        || state.moisture_bp < TEA_MIN_MOISTURE_BP
    {
        return;
    }
    let count = u32::from(ticks);
    state.steep_ticks = state
        .steep_ticks
        .saturating_add(count)
        .min(MAX_SESSION_TICKS);

    let (theanine_rate, egcg_rate) = if temp_dc > TEA_THEANINE_MAX_DC {
        (45u32, 180u32)
    } else if state.steep_ticks > 120 {
        (20u32, 120u32)
    } else {
        (120u32, 30u32)
    };
    let d_theanine = count.saturating_mul(theanine_rate).min(u32::from(BP_SCALE)) as u16;
    let d_egcg = count.saturating_mul(egcg_rate).min(u32::from(BP_SCALE)) as u16;
    state.theanine_bp = state.theanine_bp.saturating_add(d_theanine).min(BP_SCALE);
    state.egcg_bp = state.egcg_bp.saturating_add(d_egcg).min(BP_SCALE);
    state.tea_profile = expected_tea_profile(state.theanine_bp, state.egcg_bp, state.steep_ticks);
}

fn score_cooking_tea(state: &CookingTeaState) -> u16 {
    let browning = state
        .maillard_bp
        .saturating_add(state.caramel_bp)
        .saturating_add(u16::from(state.deglaze_count.min(3)) * 500)
        .min(BP_SCALE);
    let tea = match state.tea_profile {
        TeaProfile::BalancedUmami => {
            7_500 + (u32::from(state.theanine_bp) * 2_500 / u32::from(BP_SCALE)) as u16
        }
        TeaProfile::FullBodied => 6_500,
        TeaProfile::AstringentMordant => 4_800,
        TeaProfile::Delicate => 2_000,
    };
    let primary = browning.max(tea);
    let mean = ((u32::from(browning) + u32::from(tea)) / 2) as u16;
    let combined = ((u32::from(primary) * 70 + u32::from(mean) * 30) / 100) as u16;
    let char_pen = (u32::from(state.char_bp) * 4_000 / u32::from(BP_SCALE)) as u16;
    combined.saturating_sub(char_pen).min(BP_SCALE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LotId, MVP_RECIPES, RegionId};
    use proptest::prelude::*;

    #[test]
    fn temper_peak_survives_cooling_while_soak_and_softening_diverge() {
        use TemperColor::{None, OverTemperedGrey, PaleStraw, Purple, SpringBlue};

        let mut state = SmithingState {
            martensite_bp: 85,
            pearlite_bp: 9915,
            quench_stress_bp: 1090,
            temper_soak_bp: 9200,
            ..SmithingState::default()
        };
        assert_eq!(state.temper_color, None);

        for (temp_dc, soak_delta, expected) in [
            (1999, 400, (None, 9200, 1090, 85, 9915)),
            (2000, 400, (PaleStraw, 9600, 950, 85, 9915)),
            (2399, 250, (PaleStraw, 9850, 810, 85, 9915)),
            (2400, 400, (Purple, 10000, 670, 85, 9915)),
            (2799, 250, (Purple, 10000, 530, 85, 9915)),
            (2800, 400, (SpringBlue, 10000, 390, 85, 9915)),
            (3200, 250, (SpringBlue, 10000, 250, 85, 9915)),
            (2000, 400, (SpringBlue, 10000, 110, 85, 9915)),
            (3201, 250, (OverTemperedGrey, 10000, 0, 25, 9975)),
            (2399, 400, (OverTemperedGrey, 10000, 0, 25, 9975)),
            (3201, 250, (OverTemperedGrey, 10000, 0, 0, 10000)),
        ] {
            update_smithing_temper(temp_dc, &mut state, soak_delta);
            assert_eq!(
                (
                    state.temper_color,
                    state.temper_soak_bp,
                    state.quench_stress_bp,
                    state.martensite_bp,
                    state.pearlite_bp,
                ),
                expected,
                "temp_dc={temp_dc}, soak_delta={soak_delta}"
            );
        }
    }

    // Minimal positional binary serde codec (is_human_readable() == false) for
    // testing non-human-readable fixed-field round-trips inside elnath_core
    // without adding external crate dependencies.
    mod positional_binary {
        use serde::de::{
            self, Deserialize, DeserializeSeed, EnumAccess, MapAccess, SeqAccess, VariantAccess,
            Visitor,
        };
        use serde::ser::{self, Serialize};
        use std::fmt;

        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct BinError(String);

        impl fmt::Display for BinError {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
        impl std::error::Error for BinError {}
        impl ser::Error for BinError {
            fn custom<T: fmt::Display>(msg: T) -> Self {
                Self(msg.to_string())
            }
        }
        impl de::Error for BinError {
            fn custom<T: fmt::Display>(msg: T) -> Self {
                Self(msg.to_string())
            }
        }

        pub fn to_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>, BinError> {
            let mut ser = BinSer { out: Vec::new() };
            value.serialize(&mut ser)?;
            Ok(ser.out)
        }

        pub fn from_bytes<'de, T: Deserialize<'de>>(bytes: &'de [u8]) -> Result<T, BinError> {
            let mut de = BinDe { input: bytes };
            let val = T::deserialize(&mut de)?;
            if !de.input.is_empty() {
                return Err(BinError(format!(
                    "trailing binary bytes: {}",
                    de.input.len()
                )));
            }
            Ok(val)
        }

        struct BinSer {
            out: Vec<u8>,
        }

        impl BinSer {
            fn push_u32(&mut self, v: u32) {
                self.out.extend_from_slice(&v.to_le_bytes());
            }
        }

        impl ser::Serializer for &mut BinSer {
            type Ok = ();
            type Error = BinError;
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
            fn serialize_bool(self, v: bool) -> Result<(), BinError> {
                self.out.push(u8::from(v));
                Ok(())
            }
            fn serialize_i8(self, v: i8) -> Result<(), BinError> {
                self.out.push(v as u8);
                Ok(())
            }
            fn serialize_i16(self, v: i16) -> Result<(), BinError> {
                self.out.extend_from_slice(&v.to_le_bytes());
                Ok(())
            }
            fn serialize_i32(self, v: i32) -> Result<(), BinError> {
                self.out.extend_from_slice(&v.to_le_bytes());
                Ok(())
            }
            fn serialize_i64(self, v: i64) -> Result<(), BinError> {
                self.out.extend_from_slice(&v.to_le_bytes());
                Ok(())
            }
            fn serialize_u8(self, v: u8) -> Result<(), BinError> {
                self.out.push(v);
                Ok(())
            }
            fn serialize_u16(self, v: u16) -> Result<(), BinError> {
                self.out.extend_from_slice(&v.to_le_bytes());
                Ok(())
            }
            fn serialize_u32(self, v: u32) -> Result<(), BinError> {
                self.push_u32(v);
                Ok(())
            }
            fn serialize_u64(self, v: u64) -> Result<(), BinError> {
                self.out.extend_from_slice(&v.to_le_bytes());
                Ok(())
            }
            fn serialize_f32(self, _: f32) -> Result<(), BinError> {
                Err(BinError("floats forbidden".into()))
            }
            fn serialize_f64(self, _: f64) -> Result<(), BinError> {
                Err(BinError("floats forbidden".into()))
            }
            fn serialize_char(self, v: char) -> Result<(), BinError> {
                self.push_u32(v as u32);
                Ok(())
            }
            fn serialize_str(self, v: &str) -> Result<(), BinError> {
                self.push_u32(v.len() as u32);
                self.out.extend_from_slice(v.as_bytes());
                Ok(())
            }
            fn serialize_bytes(self, v: &[u8]) -> Result<(), BinError> {
                self.push_u32(v.len() as u32);
                self.out.extend_from_slice(v);
                Ok(())
            }
            fn serialize_none(self) -> Result<(), BinError> {
                self.out.push(0);
                Ok(())
            }
            fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<(), BinError> {
                self.out.push(1);
                value.serialize(self)
            }
            fn serialize_unit(self) -> Result<(), BinError> {
                Ok(())
            }
            fn serialize_unit_struct(self, _: &'static str) -> Result<(), BinError> {
                Ok(())
            }
            fn serialize_unit_variant(
                self,
                _: &'static str,
                variant_index: u32,
                _: &'static str,
            ) -> Result<(), BinError> {
                self.push_u32(variant_index);
                Ok(())
            }
            fn serialize_newtype_struct<T: ?Sized + Serialize>(
                self,
                _: &'static str,
                value: &T,
            ) -> Result<(), BinError> {
                value.serialize(self)
            }
            fn serialize_newtype_variant<T: ?Sized + Serialize>(
                self,
                _: &'static str,
                variant_index: u32,
                _: &'static str,
                value: &T,
            ) -> Result<(), BinError> {
                self.push_u32(variant_index);
                value.serialize(self)
            }
            fn serialize_seq(self, len: Option<usize>) -> Result<Self, BinError> {
                let len = len.ok_or_else(|| BinError("seq requires known length".into()))?;
                self.push_u32(len as u32);
                Ok(self)
            }
            fn serialize_tuple(self, _: usize) -> Result<Self, BinError> {
                Ok(self)
            }
            fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self, BinError> {
                Ok(self)
            }
            fn serialize_tuple_variant(
                self,
                _: &'static str,
                variant_index: u32,
                _: &'static str,
                _: usize,
            ) -> Result<Self, BinError> {
                self.push_u32(variant_index);
                Ok(self)
            }
            fn serialize_map(self, len: Option<usize>) -> Result<Self, BinError> {
                let len = len.ok_or_else(|| BinError("map requires known length".into()))?;
                self.push_u32(len as u32);
                Ok(self)
            }
            fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self, BinError> {
                Ok(self)
            }
            fn serialize_struct_variant(
                self,
                _: &'static str,
                variant_index: u32,
                _: &'static str,
                _: usize,
            ) -> Result<Self, BinError> {
                self.push_u32(variant_index);
                Ok(self)
            }
        }

        impl ser::SerializeSeq for &mut BinSer {
            type Ok = ();
            type Error = BinError;
            fn serialize_element<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), BinError> {
                v.serialize(&mut **self)
            }
            fn end(self) -> Result<(), BinError> {
                Ok(())
            }
        }
        impl ser::SerializeTuple for &mut BinSer {
            type Ok = ();
            type Error = BinError;
            fn serialize_element<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), BinError> {
                v.serialize(&mut **self)
            }
            fn end(self) -> Result<(), BinError> {
                Ok(())
            }
        }
        impl ser::SerializeTupleStruct for &mut BinSer {
            type Ok = ();
            type Error = BinError;
            fn serialize_field<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), BinError> {
                v.serialize(&mut **self)
            }
            fn end(self) -> Result<(), BinError> {
                Ok(())
            }
        }
        impl ser::SerializeTupleVariant for &mut BinSer {
            type Ok = ();
            type Error = BinError;
            fn serialize_field<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), BinError> {
                v.serialize(&mut **self)
            }
            fn end(self) -> Result<(), BinError> {
                Ok(())
            }
        }
        impl ser::SerializeMap for &mut BinSer {
            type Ok = ();
            type Error = BinError;
            fn serialize_key<T: ?Sized + Serialize>(&mut self, k: &T) -> Result<(), BinError> {
                k.serialize(&mut **self)
            }
            fn serialize_value<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), BinError> {
                v.serialize(&mut **self)
            }
            fn end(self) -> Result<(), BinError> {
                Ok(())
            }
        }
        impl ser::SerializeStruct for &mut BinSer {
            type Ok = ();
            type Error = BinError;
            fn serialize_field<T: ?Sized + Serialize>(
                &mut self,
                _: &'static str,
                v: &T,
            ) -> Result<(), BinError> {
                v.serialize(&mut **self)
            }
            fn end(self) -> Result<(), BinError> {
                Ok(())
            }
        }
        impl ser::SerializeStructVariant for &mut BinSer {
            type Ok = ();
            type Error = BinError;
            fn serialize_field<T: ?Sized + Serialize>(
                &mut self,
                _: &'static str,
                v: &T,
            ) -> Result<(), BinError> {
                v.serialize(&mut **self)
            }
            fn end(self) -> Result<(), BinError> {
                Ok(())
            }
        }

        struct BinDe<'de> {
            input: &'de [u8],
        }

        impl<'de> BinDe<'de> {
            fn take_bytes(&mut self, n: usize) -> Result<&'de [u8], BinError> {
                if self.input.len() < n {
                    return Err(BinError("unexpected EOF".into()));
                }
                let (head, tail) = self.input.split_at(n);
                self.input = tail;
                Ok(head)
            }
            fn read_u8(&mut self) -> Result<u8, BinError> {
                Ok(self.take_bytes(1)?[0])
            }
            fn read_u32(&mut self) -> Result<u32, BinError> {
                let mut buf = [0u8; 4];
                buf.copy_from_slice(self.take_bytes(4)?);
                Ok(u32::from_le_bytes(buf))
            }
        }

        struct FixedSeq<'a, 'de> {
            de: &'a mut BinDe<'de>,
            remaining: usize,
        }

        impl<'de> SeqAccess<'de> for FixedSeq<'_, 'de> {
            type Error = BinError;
            fn next_element_seed<T: DeserializeSeed<'de>>(
                &mut self,
                seed: T,
            ) -> Result<Option<T::Value>, BinError> {
                if self.remaining == 0 {
                    return Ok(None);
                }
                self.remaining -= 1;
                seed.deserialize(&mut *self.de).map(Some)
            }
        }

        impl<'de> MapAccess<'de> for FixedSeq<'_, 'de> {
            type Error = BinError;
            fn next_key_seed<K: DeserializeSeed<'de>>(
                &mut self,
                seed: K,
            ) -> Result<Option<K::Value>, BinError> {
                if self.remaining == 0 {
                    return Ok(None);
                }
                self.remaining -= 1;
                seed.deserialize(&mut *self.de).map(Some)
            }
            fn next_value_seed<V: DeserializeSeed<'de>>(
                &mut self,
                seed: V,
            ) -> Result<V::Value, BinError> {
                seed.deserialize(&mut *self.de)
            }
        }

        struct BinEnum<'a, 'de> {
            de: &'a mut BinDe<'de>,
        }

        impl<'de> EnumAccess<'de> for BinEnum<'_, 'de> {
            type Error = BinError;
            type Variant = Self;
            fn variant_seed<V: DeserializeSeed<'de>>(
                self,
                seed: V,
            ) -> Result<(V::Value, Self::Variant), BinError> {
                let idx = self.de.read_u32()?;
                let val = seed.deserialize(de::value::U32Deserializer::<BinError>::new(idx))?;
                Ok((val, self))
            }
        }

        impl<'de> VariantAccess<'de> for BinEnum<'_, 'de> {
            type Error = BinError;
            fn unit_variant(self) -> Result<(), BinError> {
                Ok(())
            }
            fn newtype_variant_seed<T: DeserializeSeed<'de>>(
                self,
                seed: T,
            ) -> Result<T::Value, BinError> {
                seed.deserialize(self.de)
            }
            fn tuple_variant<V: Visitor<'de>>(
                self,
                len: usize,
                visitor: V,
            ) -> Result<V::Value, BinError> {
                visitor.visit_seq(FixedSeq {
                    de: self.de,
                    remaining: len,
                })
            }
            fn struct_variant<V: Visitor<'de>>(
                self,
                fields: &'static [&'static str],
                visitor: V,
            ) -> Result<V::Value, BinError> {
                visitor.visit_seq(FixedSeq {
                    de: self.de,
                    remaining: fields.len(),
                })
            }
        }

        impl<'de> de::Deserializer<'de> for &mut BinDe<'de> {
            type Error = BinError;
            fn is_human_readable(&self) -> bool {
                false
            }
            fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, BinError> {
                Err(BinError("deserialize_any unsupported in binary".into()))
            }
            fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinError> {
                match self.read_u8()? {
                    0 => visitor.visit_bool(false),
                    1 => visitor.visit_bool(true),
                    other => Err(BinError(format!("invalid bool tag {other}"))),
                }
            }
            fn deserialize_i8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinError> {
                visitor.visit_i8(self.read_u8()? as i8)
            }
            fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinError> {
                let mut buf = [0u8; 2];
                buf.copy_from_slice(self.take_bytes(2)?);
                visitor.visit_i16(i16::from_le_bytes(buf))
            }
            fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinError> {
                let mut buf = [0u8; 4];
                buf.copy_from_slice(self.take_bytes(4)?);
                visitor.visit_i32(i32::from_le_bytes(buf))
            }
            fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinError> {
                let mut buf = [0u8; 8];
                buf.copy_from_slice(self.take_bytes(8)?);
                visitor.visit_i64(i64::from_le_bytes(buf))
            }
            fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinError> {
                visitor.visit_u8(self.read_u8()?)
            }
            fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinError> {
                let mut buf = [0u8; 2];
                buf.copy_from_slice(self.take_bytes(2)?);
                visitor.visit_u16(u16::from_le_bytes(buf))
            }
            fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinError> {
                visitor.visit_u32(self.read_u32()?)
            }
            fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinError> {
                let mut buf = [0u8; 8];
                buf.copy_from_slice(self.take_bytes(8)?);
                visitor.visit_u64(u64::from_le_bytes(buf))
            }
            fn deserialize_f32<V: Visitor<'de>>(self, _: V) -> Result<V::Value, BinError> {
                Err(BinError("floats forbidden".into()))
            }
            fn deserialize_f64<V: Visitor<'de>>(self, _: V) -> Result<V::Value, BinError> {
                Err(BinError("floats forbidden".into()))
            }
            fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinError> {
                let c = char::from_u32(self.read_u32()?)
                    .ok_or_else(|| BinError("invalid char".into()))?;
                visitor.visit_char(c)
            }
            fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinError> {
                let len = self.read_u32()? as usize;
                let s = std::str::from_utf8(self.take_bytes(len)?)
                    .map_err(|_| BinError("invalid utf8".into()))?;
                visitor.visit_borrowed_str(s)
            }
            fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinError> {
                self.deserialize_str(visitor)
            }
            fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinError> {
                let len = self.read_u32()? as usize;
                visitor.visit_borrowed_bytes(self.take_bytes(len)?)
            }
            fn deserialize_byte_buf<V: Visitor<'de>>(
                self,
                visitor: V,
            ) -> Result<V::Value, BinError> {
                self.deserialize_bytes(visitor)
            }
            fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinError> {
                match self.read_u8()? {
                    0 => visitor.visit_none(),
                    1 => visitor.visit_some(self),
                    other => Err(BinError(format!("invalid option tag {other}"))),
                }
            }
            fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinError> {
                visitor.visit_unit()
            }
            fn deserialize_unit_struct<V: Visitor<'de>>(
                self,
                _: &'static str,
                visitor: V,
            ) -> Result<V::Value, BinError> {
                visitor.visit_unit()
            }
            fn deserialize_newtype_struct<V: Visitor<'de>>(
                self,
                _: &'static str,
                visitor: V,
            ) -> Result<V::Value, BinError> {
                visitor.visit_newtype_struct(self)
            }
            fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinError> {
                let len = self.read_u32()? as usize;
                visitor.visit_seq(FixedSeq {
                    de: self,
                    remaining: len,
                })
            }
            fn deserialize_tuple<V: Visitor<'de>>(
                self,
                len: usize,
                visitor: V,
            ) -> Result<V::Value, BinError> {
                visitor.visit_seq(FixedSeq {
                    de: self,
                    remaining: len,
                })
            }
            fn deserialize_tuple_struct<V: Visitor<'de>>(
                self,
                _: &'static str,
                len: usize,
                visitor: V,
            ) -> Result<V::Value, BinError> {
                visitor.visit_seq(FixedSeq {
                    de: self,
                    remaining: len,
                })
            }
            fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinError> {
                let len = self.read_u32()? as usize;
                visitor.visit_map(FixedSeq {
                    de: self,
                    remaining: len,
                })
            }
            fn deserialize_struct<V: Visitor<'de>>(
                self,
                _: &'static str,
                fields: &'static [&'static str],
                visitor: V,
            ) -> Result<V::Value, BinError> {
                visitor.visit_seq(FixedSeq {
                    de: self,
                    remaining: fields.len(),
                })
            }
            fn deserialize_enum<V: Visitor<'de>>(
                self,
                _: &'static str,
                _: &'static [&'static str],
                visitor: V,
            ) -> Result<V::Value, BinError> {
                visitor.visit_enum(BinEnum { de: self })
            }
            fn deserialize_identifier<V: Visitor<'de>>(
                self,
                visitor: V,
            ) -> Result<V::Value, BinError> {
                self.deserialize_str(visitor)
            }
            fn deserialize_ignored_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, BinError> {
                Err(BinError("ignored_any unsupported".into()))
            }
        }
    }

    fn base_config(recipe_id: RecipeId, purities: &[u8], catalyst: Catalyst) -> CraftSessionConfig {
        CraftSessionConfig {
            recipe_id,
            maker_id: Maker::Actor(0),
            started_tick: 120,
            dedication_level: 4,
            streak: 2,
            input_purities: InputPurities::new(purities).unwrap(),
            catalyst,
        }
    }

    #[test]
    fn quick_craft_produces_standard_valid_items_for_all_mvp_recipes() {
        let reg = RulesRegistry::builtin();
        for recipe_id in MVP_RECIPES {
            let cfg = base_config(recipe_id, &[75, 85], Catalyst::None);
            let out = quick_craft(&cfg, reg).unwrap();
            assert_eq!(out.mode, CraftMode::QuickCraft);
            assert_eq!(out.tier, QualityTier::Standard);
            assert_eq!(out.maker_trait, None);
            assert_eq!(out.item.provenance.unwrap().tier(), QualityTier::Standard);
            assert!(out.valid_with_rules(4, 120, reg));
        }

        // Unknown recipe is rejected cleanly.
        let bad_cfg = base_config(RecipeId(999), &[50, 50], Catalyst::None);
        assert_eq!(
            quick_craft(&bad_cfg, reg),
            Err(CraftSessionError::UnknownRecipe)
        );
    }

    #[test]
    fn smithing_scheil_ttt_quench_media_and_overtemper_recovery() {
        let reg = RulesRegistry::builtin();
        let mut results = Vec::new();
        for medium in [
            QuenchMedium::Water,
            QuenchMedium::EmulsionOil,
            QuenchMedium::Air,
        ] {
            let cfg = base_config(RECIPE_BLADE, &[85, 90], Catalyst::FluxSalt);
            let mut s = CraftSession::start(cfg, reg).unwrap();
            // Heat into austenitizing window (~845 C).
            for _ in 0..5 {
                s.apply_step(CraftStep::Work, StepOption::None, reg)
                    .unwrap();
            }
            s.tick(25);
            let DisciplineProcess::Smithing(pre_q) = s.process else {
                panic!("expected smithing");
            };
            assert_eq!(pre_q.austenite_bp, BP_SCALE);
            // Quench in chosen medium.
            s.apply_step(CraftStep::Temper, StepOption::Quench(medium), reg)
                .unwrap();
            s.tick(700);
            let DisciplineProcess::Smithing(post_q) = s.process else {
                panic!("expected smithing");
            };
            assert_eq!(post_q.phase_sum_bp(), u32::from(BP_SCALE));
            results.push((medium, post_q));
        }
        let water = results[0].1;
        let oil = results[1].1;
        let air = results[2].1;
        // Water yields highest martensite and highest stress; Oil yields high martensite
        // with low stress; Air yields pearlite/bainite dominant structure.
        assert!(water.martensite_bp > oil.martensite_bp);
        assert!(water.quench_stress_bp > oil.quench_stress_bp);
        assert!(oil.martensite_bp > 7_500);
        assert!(air.pearlite_bp + air.bainite_bp > air.martensite_bp);

        // Full mastery EmulsionOil + PaleStraw/Purple temper earns MasterworkTemper.
        let mut s = CraftSession::start(
            base_config(RECIPE_BLADE, &[85, 90], Catalyst::FluxSalt),
            reg,
        )
        .unwrap();
        for _ in 0..5 {
            s.apply_step(CraftStep::Work, StepOption::None, reg)
                .unwrap();
        }
        s.tick(25);
        s.apply_step(
            CraftStep::Temper,
            StepOption::Quench(QuenchMedium::EmulsionOil),
            reg,
        )
        .unwrap();
        s.tick(120);
        // Deliberately over-temper past 320 C, then recover mid-session without bricking.
        s.apply_step(CraftStep::Temper, StepOption::TargetTempDc(3_800), reg)
            .unwrap();
        for _ in 0..6 {
            s.apply_step(CraftStep::Temper, StepOption::TargetTempDc(3_800), reg)
                .unwrap();
        }
        let DisciplineProcess::Smithing(over) = s.process else {
            panic!("expected smithing");
        };
        assert_eq!(over.temper_color, TemperColor::OverTemperedGrey);

        // Re-heat via Refine + Work, re-austenitize, re-quench, and temper to Purple (255 C).
        for _ in 0..3 {
            s.apply_step(CraftStep::Refine, StepOption::None, reg)
                .unwrap();
        }
        s.tick(25);
        s.apply_step(
            CraftStep::Temper,
            StepOption::Quench(QuenchMedium::EmulsionOil),
            reg,
        )
        .unwrap();
        s.tick(120);
        for _ in 0..4 {
            s.apply_step(CraftStep::Temper, StepOption::TargetTempDc(2_550), reg)
                .unwrap();
        }
        s.tick(20);
        let DisciplineProcess::Smithing(recovered) = s.process else {
            panic!("expected smithing");
        };
        assert!(recovered.reheated_after_overtemper);
        assert_eq!(recovered.temper_color, TemperColor::Purple);

        let out = s.finish(reg).unwrap();
        assert!(out.quality >= MAKER_TRAIT_MIN_QUALITY);
        assert!(out.purity >= MAKER_TRAIT_MIN_PURITY);
        assert_eq!(out.maker_trait, Some(MakerTrait::MasterworkTemper));
        assert!(out.valid_with_rules(4, 120 + u64::from(s.elapsed_ticks), reg));
    }

    #[test]
    fn pottery_centering_orton_cone_heat_work_and_redox_celadon_oxblood() {
        let reg = RulesRegistry::builtin();
        let mut s = CraftSession::start(
            base_config(RECIPE_POT, &[85, 85], Catalyst::WoodAshGlaze),
            reg,
        )
        .unwrap();
        // Center on wheel (4 Works).
        for _ in 0..4 {
            s.apply_step(CraftStep::Work, StepOption::None, reg)
                .unwrap();
        }
        // Switch kiln damper to Reducing before stoneware heat-work.
        s.apply_step(
            CraftStep::Refine,
            StepOption::KilnAtmosphere(KilnAtmosphere::Reducing),
            reg,
        )
        .unwrap();
        // Ramp kiln to Cone 10 (~1220 C).
        for _ in 0..5 {
            s.apply_step(CraftStep::Work, StepOption::None, reg)
                .unwrap();
        }
        s.tick(115);
        let DisciplineProcess::Pottery(mid) = s.process else {
            panic!("expected pottery");
        };
        assert_eq!(mid.cone, OrtonCone::StonewareCone10);
        assert!(matches!(
            mid.glaze,
            GlazeFinish::Celadon | GlazeFinish::Oxblood
        ));

        let out = s.finish(reg).unwrap();
        assert!(out.quality >= MAKER_TRAIT_MIN_QUALITY);
        assert!(out.purity >= MAKER_TRAIT_MIN_PURITY);
        assert_eq!(out.maker_trait, Some(MakerTrait::HeirloomVessel));
        assert!(out.valid_with_rules(4, 120 + u64::from(s.elapsed_ticks), reg));
    }

    #[test]
    fn alchemy_solvent_window_preserves_volatiles_and_scorching_penalizes_without_bricking() {
        let reg = RulesRegistry::builtin();
        // Clean HydroAlcohol extraction.
        let mut clean = CraftSession::start(
            base_config(RECIPE_HERBAL_TONIC, &[85, 90], Catalyst::PureSolvent),
            reg,
        )
        .unwrap();
        clean
            .apply_step(
                CraftStep::Start,
                StepOption::Solvent(ExtractionSolvent::HydroAlcohol),
                reg,
            )
            .unwrap();
        // 2 works -> 640 dc (dead-center of HydroAlcohol 550..=720 dc).
        clean
            .apply_step(CraftStep::Work, StepOption::None, reg)
            .unwrap();
        clean
            .apply_step(CraftStep::Work, StepOption::None, reg)
            .unwrap();
        clean.tick(75);
        // Chill & airtight seal.
        for _ in 0..4 {
            clean
                .apply_step(CraftStep::Temper, StepOption::None, reg)
                .unwrap();
        }
        let clean_out = clean.finish(reg).unwrap();
        assert!(clean_out.quality >= MAKER_TRAIT_MIN_QUALITY);
        assert!(clean_out.purity >= MAKER_TRAIT_MIN_PURITY);
        assert_eq!(clean_out.maker_trait, Some(MakerTrait::AirtightSeal));
        assert!(clean_out.valid_with_rules(4, 120 + u64::from(clean.elapsed_ticks), reg));

        // Scorched HydroAlcohol run: overheating degrades volatiles & purity, never bricks.
        let mut scorched = CraftSession::start(
            base_config(RECIPE_HERBAL_TONIC, &[85, 90], Catalyst::None),
            reg,
        )
        .unwrap();
        scorched
            .apply_step(
                CraftStep::Start,
                StepOption::Solvent(ExtractionSolvent::HydroAlcohol),
                reg,
            )
            .unwrap();
        for _ in 0..5 {
            scorched
                .apply_step(CraftStep::Work, StepOption::None, reg)
                .unwrap();
        }
        scorched.tick(60);
        let DisciplineProcess::Alchemy(st) = scorched.process else {
            panic!("expected alchemy");
        };
        assert!(st.scorch_load_bp > 0);
        assert!(st.volatile_aromatics_bp < BP_SCALE);
        let scorched_out = scorched.finish(reg).unwrap();
        assert!(scorched_out.purity < clean_out.purity);
        assert!(scorched_out.quality < clean_out.quality);
        assert!(scorched_out.valid_with_rules(4, 120 + u64::from(scorched.elapsed_ticks), reg));
    }

    #[test]
    fn cooking_water_plateau_deglaze_brake_and_oversteeped_astringent_mordant() {
        let reg = RulesRegistry::builtin();
        // 1. Water-activity plateau at 100 C, then Maillard sear, then Deglaze anti-char brake.
        let mut sear = CraftSession::start(
            base_config(RECIPE_WAYFARER_RATION, &[85, 90], Catalyst::SpringWater),
            reg,
        )
        .unwrap();
        // Heat to 100 C while moist: must hold at 1_000 dc until moisture boils off.
        for _ in 0..3 {
            sear.apply_step(CraftStep::Work, StepOption::None, reg)
                .unwrap();
        }
        assert_eq!(sear.temp_dc, WATER_BOIL_DC);

        // Boil off remaining water into Maillard zone (135-165 C).
        for _ in 0..5 {
            sear.apply_step(CraftStep::Work, StepOption::None, reg)
                .unwrap();
        }
        assert!(sear.temp_dc >= COOK_MAILLARD_MIN_DC);
        sear.tick(55);

        // Push into char zone briefly, then pull Deglaze brake.
        for _ in 0..3 {
            sear.apply_step(CraftStep::Work, StepOption::None, reg)
                .unwrap();
        }
        sear.tick(5);
        let temp_before_deglaze = sear.temp_dc;
        sear.apply_step(CraftStep::Refine, StepOption::None, reg)
            .unwrap();
        assert!(sear.temp_dc < temp_before_deglaze);
        let DisciplineProcess::CookingTea(after_deglaze) = sear.process else {
            panic!("expected cooking");
        };
        assert_eq!(after_deglaze.deglaze_count, 1);
        assert!(after_deglaze.moisture_bp >= 2_500);

        // Finish with balanced tea steep.
        sear.apply_step(
            CraftStep::Temper,
            StepOption::CulinaryFocus(CulinaryFocus::TeaInfusion),
            reg,
        )
        .unwrap();
        sear.tick(55);
        let out = sear.finish(reg).unwrap();
        assert!(out.quality >= MAKER_TRAIT_MIN_QUALITY);
        assert!(out.purity >= MAKER_TRAIT_MIN_PURITY);
        assert_eq!(out.maker_trait, Some(MakerTrait::ClearInfusion));
        assert!(!out.usable_as_dye_mordant);
        assert!(out.valid_with_rules(4, 120 + u64::from(sear.elapsed_ticks), reg));

        // 2. Over-steeped high-temp tea -> AstringentMordant, usable, zero bricking.
        let mut steep = CraftSession::start(
            base_config(RECIPE_WAYFARER_RATION, &[60, 60], Catalyst::None),
            reg,
        )
        .unwrap();
        steep
            .apply_step(
                CraftStep::Start,
                StepOption::CulinaryFocus(CulinaryFocus::TeaInfusion),
                reg,
            )
            .unwrap();
        for _ in 0..5 {
            steep
                .apply_step(CraftStep::Work, StepOption::TargetTempDc(960), reg)
                .unwrap();
        }
        steep.tick(70);
        let DisciplineProcess::CookingTea(tea_state) = steep.process else {
            panic!("expected cooking");
        };
        assert_eq!(tea_state.tea_profile, TeaProfile::AstringentMordant);
        let mordant_out = steep.finish(reg).unwrap();
        assert!(mordant_out.usable_as_dye_mordant);
        assert!(mordant_out.valid_with_rules(4, 120 + u64::from(steep.elapsed_ticks), reg));
    }

    #[test]
    fn anti_laundering_blocks_zero_purity_inflation_without_refinement_or_catalyst() {
        let reg = RulesRegistry::builtin();
        for recipe_id in MVP_RECIPES {
            let cfg = CraftSessionConfig {
                recipe_id,
                maker_id: Maker::Actor(0),
                started_tick: 60,
                dedication_level: MAX_DISCIPLINE_LEVEL,
                streak: MAX_STREAK,
                input_purities: InputPurities::new(&[0, 0]).unwrap(),
                catalyst: Catalyst::None,
            };
            // Quick-craft cap.
            let q = quick_craft(&cfg, reg).unwrap();
            assert!(q.purity <= ANTI_LAUNDERING_BASE_CAP);

            // Mastery craft with no Refine and no Catalyst: still <= 50.
            let mut s = CraftSession::start(cfg, reg).unwrap();
            for _ in 0..5 {
                s.apply_step(CraftStep::Work, StepOption::None, reg)
                    .unwrap();
            }
            s.tick(60);
            let m = s.finish(reg).unwrap();
            assert!(m.purity <= ANTI_LAUNDERING_BASE_CAP);
        }

        // Genuine refinement + matching catalyst CAN legitimately raise purity above 50.
        let cfg = CraftSessionConfig {
            recipe_id: RECIPE_BLADE,
            maker_id: Maker::Actor(0),
            started_tick: 60,
            dedication_level: 5,
            streak: 3,
            input_purities: InputPurities::new(&[0, 0]).unwrap(),
            catalyst: Catalyst::FluxSalt,
        };
        let mut s = CraftSession::start(cfg, reg).unwrap();
        for _ in 0..5 {
            s.apply_step(CraftStep::Work, StepOption::None, reg)
                .unwrap();
        }
        for _ in 0..4 {
            s.apply_step(CraftStep::Refine, StepOption::None, reg)
                .unwrap();
        }
        s.tick(25);
        s.apply_step(
            CraftStep::Temper,
            StepOption::Quench(QuenchMedium::EmulsionOil),
            reg,
        )
        .unwrap();
        s.tick(120);
        for _ in 0..4 {
            s.apply_step(CraftStep::Temper, StepOption::TargetTempDc(2_550), reg)
                .unwrap();
        }
        s.tick(20);
        let refined = s.finish(reg).unwrap();
        assert!(refined.purity > ANTI_LAUNDERING_BASE_CAP);
        assert!(refined.valid_with_rules(1, 60 + u64::from(s.elapsed_ticks), reg));
    }

    #[test]
    fn canonical_serde_omits_defaults_in_json_and_encodes_all_fields_in_binary() {
        let reg = RulesRegistry::builtin();
        let cfg = CraftSessionConfig {
            recipe_id: RECIPE_POT,
            maker_id: Maker::Actor(1),
            started_tick: 300,
            dedication_level: 2,
            streak: 0,
            input_purities: InputPurities::new(&[40, 60]).unwrap(),
            catalyst: Catalyst::None,
        };
        let session = CraftSession::start(cfg, reg).unwrap();
        let json = serde_json::to_string(&session).unwrap();
        assert!(!json.contains(r#""streak""#));
        assert!(!json.contains(r#""catalyst""#));
        assert!(!json.contains(r#""events""#));
        assert!(!json.contains(r#""trailing_ticks""#));
        assert!(!json.contains(r#""terminal""#));
        assert!(!json.contains(r#""refinement_actions""#));
        assert!(!json.contains(r#""impurity_bp""#));
        let from_json: CraftSession = serde_json::from_str(&json).unwrap();
        assert_eq!(from_json, session);

        let bin = positional_binary::to_bytes(&session).unwrap();
        let from_bin: CraftSession = positional_binary::from_bytes(&bin).unwrap();
        assert_eq!(from_bin, session);

        // Multi-tick, multi-step active, finished, and cancelled sessions round-trip bit-identically.
        let mut active = CraftSession::start(
            base_config(RECIPE_BLADE, &[75, 85], Catalyst::FluxSalt),
            reg,
        )
        .unwrap();
        active.tick(15);
        active
            .apply_step(CraftStep::Work, StepOption::None, reg)
            .unwrap();
        active.tick(30);
        active
            .apply_step(CraftStep::Refine, StepOption::None, reg)
            .unwrap();
        active.tick(45);
        let active_json = active.to_json(reg).unwrap();
        assert_eq!(CraftSession::from_json(&active_json, reg).unwrap(), active);
        let active_bin = positional_binary::to_bytes(&active).unwrap();
        assert_eq!(
            positional_binary::from_bytes::<CraftSession>(&active_bin).unwrap(),
            active
        );

        let mut cancelled = active;
        cancelled
            .apply_step(CraftStep::Cancel, StepOption::None, reg)
            .unwrap();
        let cancel_json = cancelled.to_json(reg).unwrap();
        assert_eq!(
            CraftSession::from_json(&cancel_json, reg).unwrap(),
            cancelled
        );
        let cancel_bin = positional_binary::to_bytes(&cancelled).unwrap();
        assert_eq!(
            positional_binary::from_bytes::<CraftSession>(&cancel_bin).unwrap(),
            cancelled
        );

        let mut finished = active;
        let _ = finished.finish(reg).unwrap();
        let finish_json = finished.to_json(reg).unwrap();
        assert_eq!(
            CraftSession::from_json(&finish_json, reg).unwrap(),
            finished
        );
        let finish_bin = positional_binary::to_bytes(&finished).unwrap();
        assert_eq!(
            positional_binary::from_bytes::<CraftSession>(&finish_bin).unwrap(),
            finished
        );

        let out = quick_craft(&cfg, reg).unwrap();
        let out_json = serde_json::to_string(&out).unwrap();
        assert!(!out_json.contains(r#""maker_trait""#));
        assert!(!out_json.contains(r#""catalyst_used""#));
        assert!(!out_json.contains(r#""usable_as_dye_mordant""#));
        assert_eq!(
            serde_json::from_str::<CraftOutcome>(&out_json).unwrap(),
            out
        );

        let out_bin = positional_binary::to_bytes(&out).unwrap();
        assert_eq!(
            positional_binary::from_bytes::<CraftOutcome>(&out_bin).unwrap(),
            out
        );
    }

    #[test]
    fn cancel_closes_session_and_rejects_further_steps_without_panicking() {
        let reg = RulesRegistry::builtin();
        let mut s =
            CraftSession::start(base_config(RECIPE_BLADE, &[50, 50], Catalyst::None), reg).unwrap();
        assert_eq!(
            s.apply_step(CraftStep::Cancel, StepOption::None, reg),
            Ok(StepOutcome::Cancelled)
        );
        assert_eq!(s.status, SessionStatus::Cancelled);
        assert_eq!(
            s.apply_step(CraftStep::Work, StepOption::None, reg),
            Err(CraftSessionError::SessionClosed)
        );
        assert_eq!(s.finish(reg), Err(CraftSessionError::SessionClosed));
        // Ticking a closed session is a safe no-op.
        let before = s;
        s.tick(60);
        assert_eq!(s, before);
    }

    #[test]
    fn input_purities_validation_and_pottery_overfire_never_bricks() {
        let reg = RulesRegistry::builtin();
        assert_eq!(
            InputPurities::new(&[101]),
            Err(CraftSessionError::PurityOutOfRange)
        );
        assert_eq!(
            InputPurities::new(&[50; MAX_RECIPE_INPUTS + 1]),
            Err(CraftSessionError::TooManyInputs)
        );
        assert!(serde_json::from_str::<InputPurities>("[101]").is_err());
        assert!(serde_json::from_str::<InputPurities>("[1,2,3,4,5,6,7,8,9]").is_err());

        // Over-fired stoneware stays usable (zero-bricking) and valid.
        let mut s =
            CraftSession::start(base_config(RECIPE_POT, &[80, 80], Catalyst::None), reg).unwrap();
        for _ in 0..10 {
            s.apply_step(CraftStep::Work, StepOption::None, reg)
                .unwrap();
        }
        s.tick(400);
        let DisciplineProcess::Pottery(over) = s.process else {
            panic!("expected pottery");
        };
        assert_eq!(over.cone, OrtonCone::OverFiredBlister);
        let out = s.finish(reg).unwrap();
        assert!(out.valid_with_rules(4, 120 + u64::from(s.elapsed_ticks), reg));
        assert!(out.quality >= MIN_CRAFT_QUALITY);
    }

    #[test]
    fn resident_makers_are_rejected_across_quick_craft_sessions_and_outcomes() {
        let reg = RulesRegistry::builtin();
        let lot = LotId {
            region: RegionId {
                seed: 42,
                x: 0,
                z: 0,
            },
            slot: 1,
        };
        let resident = Maker::Resident(lot);

        for recipe_id in MVP_RECIPES {
            let cfg = CraftSessionConfig {
                recipe_id,
                maker_id: resident,
                started_tick: 60,
                dedication_level: 3,
                streak: 2,
                input_purities: InputPurities::new(&[60, 60]).unwrap(),
                catalyst: Catalyst::None,
            };
            assert_eq!(
                quick_craft(&cfg, reg),
                Err(CraftSessionError::UnsupportedMaker)
            );
            assert_eq!(
                CraftSession::start(cfg, reg),
                Err(CraftSessionError::UnsupportedMaker)
            );
        }

        // Replay with Maker::Resident is rejected at deserialize time (JSON and binary).
        let resident_replay = CraftSessionReplay {
            config: CraftSessionConfig {
                recipe_id: RECIPE_BLADE,
                maker_id: resident,
                started_tick: 60,
                dedication_level: 3,
                streak: 2,
                input_purities: InputPurities::new(&[60, 60]).unwrap(),
                catalyst: Catalyst::None,
            },
            events: SessionEvents::default(),
            trailing_ticks: 0,
            terminal: None,
        };
        let json = serde_json::to_string(&resident_replay).unwrap();
        assert!(serde_json::from_str::<CraftSession>(&json).is_err());
        assert_eq!(
            CraftSession::from_json(json.as_bytes(), reg),
            Err(CraftSessionError::UnsupportedMaker)
        );
        let bin = positional_binary::to_bytes(&resident_replay).unwrap();
        assert!(positional_binary::from_bytes::<CraftSession>(&bin).is_err());

        // In-memory tampered session with Maker::Resident fails valid(), apply_step(), and finish().
        let mut tampered =
            CraftSession::start(base_config(RECIPE_BLADE, &[60, 60], Catalyst::None), reg).unwrap();
        tampered.maker_id = resident;
        assert!(!tampered.valid(reg));
        assert_eq!(
            tampered.apply_step(CraftStep::Work, StepOption::None, reg),
            Err(CraftSessionError::InvalidSessionState)
        );
        assert_eq!(
            tampered.finish(reg),
            Err(CraftSessionError::InvalidSessionState)
        );

        // Tampered CraftOutcome carrying a Resident-provenance Item fails valid_with_rules.
        let mut outcome =
            quick_craft(&base_config(RECIPE_BLADE, &[60, 60], Catalyst::None), reg).unwrap();
        let prov = outcome.item.provenance.as_mut().unwrap();
        prov.maker_id = resident;
        prov.streak = 1;
        assert!(outcome.item.valid_with_rules(4, 120, reg));
        assert!(!outcome.valid_with_rules(4, 120, reg));
    }

    #[test]
    fn tampered_refinement_actions_cannot_launder_zero_purity_inputs() {
        let reg = RulesRegistry::builtin();
        for recipe_id in MVP_RECIPES {
            let cfg = CraftSessionConfig {
                recipe_id,
                maker_id: Maker::Actor(0),
                started_tick: 60,
                dedication_level: MAX_DISCIPLINE_LEVEL,
                streak: MAX_STREAK,
                input_purities: InputPurities::new(&[0, 0]).unwrap(),
                catalyst: Catalyst::None,
            };
            let base = CraftSession::start(cfg, reg).unwrap();

            // Unknown/forged JSON fields ("refinement_actions": 4, "impurity_bp": 7200)
            // are rejected at decode time by #[serde(deny_unknown_fields)].
            let base_json = serde_json::to_string(&base).unwrap();
            let forged_ref_json =
                base_json.replacen("{", r#"{"refinement_actions":4,"impurity_bp":7200,"#, 1);
            assert!(serde_json::from_str::<CraftSession>(&forged_ref_json).is_err());
            assert_eq!(
                CraftSession::from_json(forged_ref_json.as_bytes(), reg),
                Err(CraftSessionError::InvalidSessionState)
            );

            let forged_temp_json = base_json.replacen("{", r#"{"temp_dc":8400,"#, 1);
            assert!(serde_json::from_str::<CraftSession>(&forged_temp_json).is_err());

            // In-memory tampering of refinement_actions + impurity_bp is rejected by
            // replay-backed valid(), apply_step(), finish(), and verified_refinements().
            let mut forged_in_mem = base;
            forged_in_mem.refinement_actions = 4;
            forged_in_mem.impurity_bp = 7_200;
            assert!(!forged_in_mem.valid(reg));
            assert_eq!(forged_in_mem.verified_refinements(), 0);
            assert_eq!(
                forged_in_mem.anti_laundering_cap(),
                ANTI_LAUNDERING_BASE_CAP
            );
            assert_eq!(forged_in_mem.purity_preview(reg), None);
            assert_eq!(
                forged_in_mem.apply_step(CraftStep::Work, StepOption::None, reg),
                Err(CraftSessionError::InvalidSessionState)
            );
            assert_eq!(
                forged_in_mem.finish(reg),
                Err(CraftSessionError::InvalidSessionState)
            );

            // Replaying a zero-purity catalyst-free session with elapsed_ticks > 0 and no
            // genuine CraftStep::Refine can NEVER exceed the anti-laundering purity cap (50).
            let mut valid_no_refine = base;
            valid_no_refine.tick(50);
            valid_no_refine
                .apply_step(CraftStep::Work, StepOption::None, reg)
                .unwrap();
            valid_no_refine.tick(120);
            let wire_json = valid_no_refine.to_json(reg).unwrap();
            let mut restored = CraftSession::from_json(&wire_json, reg).unwrap();
            assert_eq!(restored, valid_no_refine);
            assert_eq!(restored.verified_refinements(), 0);
            assert_eq!(restored.anti_laundering_cap(), ANTI_LAUNDERING_BASE_CAP);
            let out = restored.finish(reg).unwrap();
            assert!(out.purity <= ANTI_LAUNDERING_BASE_CAP);
        }

        // Action log capacity: 64 active steps succeed, 65th returns ActionLogFull,
        // and Finish still succeeds (zero-bricking).
        let mut cap_session =
            CraftSession::start(base_config(RECIPE_BLADE, &[60, 60], Catalyst::None), reg).unwrap();
        for _ in 0..MAX_SESSION_EVENTS {
            cap_session
                .apply_step(CraftStep::Work, StepOption::None, reg)
                .unwrap();
        }
        assert_eq!(cap_session.events().len(), MAX_SESSION_EVENTS);
        assert_eq!(
            cap_session.apply_step(CraftStep::Work, StepOption::None, reg),
            Err(CraftSessionError::ActionLogFull)
        );
        // Round-trip at full 64-event capacity, then Finish cleanly.
        let full_bin = positional_binary::to_bytes(&cap_session).unwrap();
        let mut restored_full: CraftSession = positional_binary::from_bytes(&full_bin).unwrap();
        assert_eq!(restored_full, cap_session);
        let out = restored_full.finish(reg).unwrap();
        assert!(out.valid_with_rules(4, 120 + u64::from(restored_full.elapsed_ticks), reg));
    }

    #[test]
    fn malformed_restored_sessions_and_recipe_process_mismatches_are_rejected() {
        let reg = RulesRegistry::builtin();

        // In-memory blade tampered with CookingTea AstringentMordant process is rejected.
        let mut mismatched =
            CraftSession::start(base_config(RECIPE_BLADE, &[60, 60], Catalyst::None), reg).unwrap();
        mismatched.process = DisciplineProcess::CookingTea(CookingTeaState {
            focus: CulinaryFocus::TeaInfusion,
            moisture_bp: 4_000,
            maillard_bp: 0,
            caramel_bp: 0,
            char_bp: 0,
            deglaze_count: 0,
            theanine_bp: 1_500,
            egcg_bp: 8_000,
            steep_ticks: 80,
            tea_profile: TeaProfile::AstringentMordant,
        });
        assert!(!mismatched.valid(reg));
        assert_eq!(mismatched.purity_preview(reg), None);
        assert_eq!(mismatched.quality_preview(reg), None);
        assert_eq!(
            mismatched.apply_step(CraftStep::Work, StepOption::None, reg),
            Err(CraftSessionError::InvalidSessionState)
        );
        assert_eq!(
            mismatched.finish(reg),
            Err(CraftSessionError::InvalidSessionState)
        );
        // And JSON with an injected "process" field is rejected at decode time.
        let base_json = serde_json::to_string(
            &CraftSession::start(base_config(RECIPE_BLADE, &[60, 60], Catalyst::None), reg)
                .unwrap(),
        )
        .unwrap();
        let injected_process = base_json.replacen("{", r#"{"process":"invalid","#, 1);
        assert!(serde_json::from_str::<CraftSession>(&injected_process).is_err());

        // Malformed replays (terminal step inside events, trailing_ticks after terminal,
        // or total ticks exceeding MAX_SESSION_TICKS) are rejected by from_replay & serde.
        let mut bad_step_events = SessionEvents::default();
        bad_step_events
            .push(CraftSessionEvent {
                dt_ticks: 0,
                step: CraftStep::Finish,
                option: StepOption::None,
            })
            .unwrap();
        let bad_replay = CraftSessionReplay {
            config: base_config(RECIPE_BLADE, &[60, 60], Catalyst::None),
            events: bad_step_events,
            trailing_ticks: 0,
            terminal: None,
        };
        assert_eq!(
            CraftSession::from_replay(bad_replay, reg),
            Err(CraftSessionError::InvalidSessionState)
        );
        let bad_replay_bin = positional_binary::to_bytes(&bad_replay).unwrap();
        assert!(positional_binary::from_bytes::<CraftSession>(&bad_replay_bin).is_err());

        let trailing_after_term = CraftSessionReplay {
            config: base_config(RECIPE_BLADE, &[60, 60], Catalyst::None),
            events: SessionEvents::default(),
            trailing_ticks: 5,
            terminal: Some(TerminalAction {
                dt_ticks: 0,
                kind: TerminalKind::Cancel,
            }),
        };
        assert_eq!(
            CraftSession::from_replay(trailing_after_term, reg),
            Err(CraftSessionError::InvalidSessionState)
        );

        let excessive_ticks = CraftSessionReplay {
            config: base_config(RECIPE_BLADE, &[60, 60], Catalyst::None),
            events: SessionEvents::default(),
            trailing_ticks: u16::MAX,
            terminal: None,
        };
        assert_eq!(
            CraftSession::from_replay(excessive_ticks, reg),
            Err(CraftSessionError::InvalidSessionState)
        );

        // Forged in-memory pottery glaze and tea_profile are rejected.
        let mut forged_pot =
            CraftSession::start(base_config(RECIPE_POT, &[60, 60], Catalyst::None), reg).unwrap();
        if let DisciplineProcess::Pottery(ref mut s) = forged_pot.process {
            s.glaze = GlazeFinish::Celadon;
        }
        assert!(!forged_pot.valid(reg));
        assert_eq!(
            forged_pot.finish(reg),
            Err(CraftSessionError::InvalidSessionState)
        );

        let mut forged_tea = CraftSession::start(
            base_config(RECIPE_WAYFARER_RATION, &[60, 60], Catalyst::None),
            reg,
        )
        .unwrap();
        if let DisciplineProcess::CookingTea(ref mut s) = forged_tea.process {
            s.tea_profile = TeaProfile::AstringentMordant;
        }
        assert!(!forged_tea.valid(reg));
        assert_eq!(
            forged_tea.finish(reg),
            Err(CraftSessionError::InvalidSessionState)
        );
    }

    #[test]
    fn outcome_validation_rejects_contradictory_metadata() {
        let reg = RulesRegistry::builtin();
        let quick_blade =
            quick_craft(&base_config(RECIPE_BLADE, &[75, 85], Catalyst::None), reg).unwrap();
        assert!(quick_blade.valid_with_rules(4, 120, reg));

        // 1. Quick-crafted blade marked usable_as_dye_mordant = true -> rejected.
        let mut bad_mordant = quick_blade;
        bad_mordant.usable_as_dye_mordant = true;
        assert!(!bad_mordant.valid_with_rules(4, 120, reg));

        // 2. Quick-craft with nonzero streak or wrong execution_score_bp -> rejected.
        let mut bad_streak = quick_blade;
        bad_streak.item.provenance.as_mut().unwrap().streak = 1;
        assert!(!bad_streak.valid_with_rules(4, 120, reg));

        let mut bad_exec = quick_blade;
        bad_exec.execution_score_bp = 9_000;
        assert!(!bad_exec.valid_with_rules(4, 120, reg));

        // 3. Mastery blade with dye mordant or wrong discipline MakerTrait -> rejected.
        let mut s = CraftSession::start(
            base_config(RECIPE_BLADE, &[85, 90], Catalyst::FluxSalt),
            reg,
        )
        .unwrap();
        for _ in 0..5 {
            s.apply_step(CraftStep::Work, StepOption::None, reg)
                .unwrap();
        }
        s.tick(25);
        s.apply_step(
            CraftStep::Temper,
            StepOption::Quench(QuenchMedium::EmulsionOil),
            reg,
        )
        .unwrap();
        s.tick(120);
        for _ in 0..4 {
            s.apply_step(CraftStep::Temper, StepOption::TargetTempDc(2_550), reg)
                .unwrap();
        }
        s.tick(20);
        let mastery_blade = s.finish(reg).unwrap();
        let finish_tick = 120 + u64::from(s.elapsed_ticks);
        assert!(mastery_blade.valid_with_rules(4, finish_tick, reg));

        let mut blade_mordant = mastery_blade;
        blade_mordant.usable_as_dye_mordant = true;
        assert!(!blade_mordant.valid_with_rules(4, finish_tick, reg));

        let mut wrong_trait = mastery_blade;
        wrong_trait.maker_trait = Some(MakerTrait::HeirloomVessel);
        assert!(!wrong_trait.valid_with_rules(4, finish_tick, reg));

        // 4. Contradictory QualityTier for quality/purity -> rejected.
        let mut wrong_tier = mastery_blade;
        wrong_tier.tier = QualityTier::Standard;
        assert!(!wrong_tier.valid_with_rules(4, finish_tick, reg));

        // 5. Item provenance skill_level mismatched with outcome.quality -> rejected.
        let mut wrong_level = mastery_blade;
        wrong_level.item = Item::crafted_stamped(
            ItemKind::Blade,
            Maker::Actor(0),
            finish_tick,
            0,
            2,
            mastery_blade.purity,
            mastery_blade.item.craft_stamp.unwrap(),
        );
        assert!(wrong_level.item.valid_with_rules(4, finish_tick, reg));
        assert!(!wrong_level.valid_with_rules(4, finish_tick, reg));

        // 6. ClearInfusion + usable_as_dye_mordant simultaneously -> rejected.
        let mut cook = CraftSession::start(
            base_config(RECIPE_WAYFARER_RATION, &[85, 90], Catalyst::SpringWater),
            reg,
        )
        .unwrap();
        for _ in 0..8 {
            cook.apply_step(CraftStep::Work, StepOption::None, reg)
                .unwrap();
        }
        cook.tick(55);
        cook.apply_step(CraftStep::Refine, StepOption::None, reg)
            .unwrap();
        cook.apply_step(
            CraftStep::Temper,
            StepOption::CulinaryFocus(CulinaryFocus::TeaInfusion),
            reg,
        )
        .unwrap();
        cook.tick(55);
        let mut clear_cook = cook.finish(reg).unwrap();
        let cook_tick = 120 + u64::from(cook.elapsed_ticks);
        assert_eq!(clear_cook.maker_trait, Some(MakerTrait::ClearInfusion));
        assert!(clear_cook.valid_with_rules(4, cook_tick, reg));
        clear_cook.usable_as_dye_mordant = true;
        assert!(!clear_cook.valid_with_rules(4, cook_tick, reg));

        // 7. Impossible quality/execution combination: catalyst-free mastery outcome with
        // execution_score_bp = 0 and purity = 100 is capped at 56 (42..=56), so quality = 100
        // (and 57, and 41) MUST be rejected.
        assert_eq!(
            reachable_quality_bounds(
                CraftMode::Mastery,
                CraftDiscipline::Smithing,
                0,
                100,
                Catalyst::None,
            ),
            (42, 56)
        );
        let blade_stamp = CraftStamp::new(RECIPE_BLADE, DISCIPLINE_SMITHING, reg);
        let impossible_mastery = CraftOutcome {
            mode: CraftMode::Mastery,
            item: Item::crafted_stamped(
                ItemKind::Blade,
                Maker::Actor(0),
                120,
                quantized_skill_level(100),
                5,
                100,
                blade_stamp,
            ),
            quality: 100,
            purity: 100,
            tier: QualityTier::Legendary,
            execution_score_bp: 0,
            maker_trait: Some(MakerTrait::MasterworkTemper),
            catalyst_used: Catalyst::None,
            usable_as_dye_mordant: false,
        };
        assert!(impossible_mastery.item.valid_with_rules(4, 120, reg));
        assert!(!impossible_mastery.valid_with_rules(4, 120, reg));

        for bad_q in [41u8, 57u8, 85u8] {
            let tier = if bad_q >= MAKER_TRAIT_MIN_QUALITY {
                QualityTier::Masterwork
            } else {
                QualityTier::Standard
            };
            let forged_q = CraftOutcome {
                mode: CraftMode::Mastery,
                item: Item::crafted_stamped(
                    ItemKind::Blade,
                    Maker::Actor(0),
                    120,
                    quantized_skill_level(bad_q),
                    0,
                    100,
                    blade_stamp,
                ),
                quality: bad_q,
                purity: 100,
                tier,
                execution_score_bp: 0,
                maker_trait: None,
                catalyst_used: Catalyst::None,
                usable_as_dye_mordant: false,
            };
            assert!(!forged_q.valid_with_rules(4, 120, reg));
        }

        // Valid in-range quality (56) for the same parameters passes.
        let valid_cap = CraftOutcome {
            mode: CraftMode::Mastery,
            item: Item::crafted_stamped(
                ItemKind::Blade,
                Maker::Actor(0),
                120,
                quantized_skill_level(56),
                0,
                100,
                blade_stamp,
            ),
            quality: 56,
            purity: 100,
            tier: QualityTier::Standard,
            execution_score_bp: 0,
            maker_trait: None,
            catalyst_used: Catalyst::None,
            usable_as_dye_mordant: false,
        };
        assert!(valid_cap.valid_with_rules(4, 120, reg));

        // Quick-Craft out-of-bounds quality (e.g. purity 0, no catalyst => 30..=52; 71 rejected).
        let bad_quick = CraftOutcome {
            mode: CraftMode::QuickCraft,
            item: Item::crafted_stamped(
                ItemKind::Blade,
                Maker::Actor(0),
                120,
                quantized_skill_level(71),
                0,
                0,
                blade_stamp,
            ),
            quality: 71,
            purity: 0,
            tier: QualityTier::Standard,
            execution_score_bp: 5_000,
            maker_trait: None,
            catalyst_used: Catalyst::None,
            usable_as_dye_mordant: false,
        };
        assert!(!bad_quick.valid_with_rules(4, 120, reg));
    }

    #[test]
    fn integer_extrema_never_overflow_panic_or_invalidate_items() {
        let reg = RulesRegistry::builtin();
        for recipe_id in MVP_RECIPES {
            for started_tick in [0u64, u64::MAX - 5, u64::MAX] {
                let cfg = CraftSessionConfig {
                    recipe_id,
                    maker_id: Maker::Actor(0),
                    started_tick,
                    dedication_level: u8::MAX,
                    streak: u8::MAX,
                    input_purities: InputPurities::from_clamped(&[u8::MAX; MAX_RECIPE_INPUTS + 2]),
                    catalyst: Catalyst::RefinedCharcoal,
                };
                let q = quick_craft(&cfg, reg).unwrap();
                assert!(q.valid_with_rules(1, u64::MAX, reg));

                let mut s = CraftSession::start(cfg, reg).unwrap();
                assert!(s.valid(reg));
                s.apply_step(CraftStep::Work, StepOption::TargetTempDc(i32::MAX), reg)
                    .unwrap();
                assert!(s.valid(reg));
                s.apply_step(CraftStep::Temper, StepOption::TargetTempDc(i32::MIN), reg)
                    .unwrap();
                assert!(s.valid(reg));
                s.apply_step(CraftStep::Refine, StepOption::TargetTempDc(i32::MAX), reg)
                    .unwrap();
                assert!(s.valid(reg));
                // Full u16::MAX ticks saturates cleanly at MAX_SESSION_TICKS.
                s.tick(u16::MAX);
                assert_eq!(s.elapsed_ticks, MAX_SESSION_TICKS);
                assert!(s.valid(reg));

                let out = s.finish(reg).unwrap();
                let finish_tick = started_tick.saturating_add(u64::from(s.elapsed_ticks));
                assert!(out.valid_with_rules(1, finish_tick, reg));
                assert!(out.item.valid_with_rules(1, u64::MAX, reg));
            }
        }
    }

    fn arb_recipe() -> impl Strategy<Value = RecipeId> {
        prop_oneof![
            Just(RECIPE_POT),
            Just(RECIPE_BLADE),
            Just(RECIPE_HERBAL_TONIC),
            Just(RECIPE_WAYFARER_RATION),
        ]
    }

    fn arb_catalyst() -> impl Strategy<Value = Catalyst> {
        prop_oneof![
            Just(Catalyst::None),
            Just(Catalyst::FluxSalt),
            Just(Catalyst::WoodAshGlaze),
            Just(Catalyst::PureSolvent),
            Just(Catalyst::SpringWater),
            Just(Catalyst::RefinedCharcoal),
        ]
    }

    fn arb_step() -> impl Strategy<Value = CraftStep> {
        prop_oneof![
            Just(CraftStep::Start),
            Just(CraftStep::Work),
            Just(CraftStep::Refine),
            Just(CraftStep::Temper),
            Just(CraftStep::Finish),
            Just(CraftStep::Cancel),
        ]
    }

    fn arb_non_terminal_step() -> impl Strategy<Value = CraftStep> {
        prop_oneof![
            Just(CraftStep::Start),
            Just(CraftStep::Work),
            Just(CraftStep::Refine),
            Just(CraftStep::Temper),
        ]
    }

    fn arb_option() -> impl Strategy<Value = StepOption> {
        prop_oneof![
            Just(StepOption::None),
            Just(StepOption::Quench(QuenchMedium::Water)),
            Just(StepOption::Quench(QuenchMedium::EmulsionOil)),
            Just(StepOption::Quench(QuenchMedium::Air)),
            Just(StepOption::KilnAtmosphere(KilnAtmosphere::Oxidizing)),
            Just(StepOption::KilnAtmosphere(KilnAtmosphere::Neutral)),
            Just(StepOption::KilnAtmosphere(KilnAtmosphere::Reducing)),
            Just(StepOption::Solvent(ExtractionSolvent::Water)),
            Just(StepOption::Solvent(ExtractionSolvent::HydroAlcohol)),
            Just(StepOption::Solvent(ExtractionSolvent::ColdGlycerin)),
            Just(StepOption::CulinaryFocus(CulinaryFocus::RationSear)),
            Just(StepOption::CulinaryFocus(CulinaryFocus::TeaInfusion)),
            prop_oneof![Just(i32::MIN), Just(i32::MAX), -500i32..=18_000i32,]
                .prop_map(StepOption::TargetTempDc),
        ]
    }

    fn arb_started_tick() -> impl Strategy<Value = u64> {
        prop_oneof![0u64..1_000_000u64, (u64::MAX - 100)..=u64::MAX,]
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        #[test]
        fn proptest_arbitrary_step_sequences_never_panic_overflow_or_break_validity(
            recipe_id in arb_recipe(),
            actor in 0usize..16usize,
            started_tick in arb_started_tick(),
            dedication in 0u8..=u8::MAX,
            streak in 0u8..=u8::MAX,
            purities in prop::collection::vec(0u8..=100u8, 0..=MAX_RECIPE_INPUTS),
            catalyst in arb_catalyst(),
            actions in prop::collection::vec((arb_step(), arb_option(), 0u16..=180u16), 0..40),
        ) {
            let reg = RulesRegistry::builtin();
            let cfg = CraftSessionConfig {
                recipe_id,
                maker_id: Maker::Actor(actor),
                started_tick,
                dedication_level: dedication,
                streak,
                input_purities: InputPurities::new(&purities).unwrap(),
                catalyst,
            };
            let mut session = CraftSession::start(cfg, reg).unwrap();
            prop_assert!(session.valid(reg));

            for (step, option, ticks) in actions {
                session.tick(ticks);
                prop_assert!(session.valid(reg));
                let res = session.apply_step(step, option, reg);
                prop_assert!(session.valid(reg));
                if let Ok(StepOutcome::Finished(outcome)) = res {
                    let finish_tick = started_tick.saturating_add(u64::from(session.elapsed_ticks));
                    prop_assert!(outcome.valid_with_rules(16, finish_tick, reg));
                }
            }
        }

        #[test]
        fn proptest_zero_bricking_every_finish_produces_valid_stamped_item(
            recipe_id in arb_recipe(),
            actor in 0usize..16usize,
            started_tick in arb_started_tick(),
            dedication in 0u8..=u8::MAX,
            streak in 0u8..=u8::MAX,
            purities in prop::collection::vec(0u8..=100u8, 0..=MAX_RECIPE_INPUTS),
            catalyst in arb_catalyst(),
            actions in prop::collection::vec((arb_non_terminal_step(), arb_option(), 0u16..=120u16), 0..30),
        ) {
            let reg = RulesRegistry::builtin();
            let cfg = CraftSessionConfig {
                recipe_id,
                maker_id: Maker::Actor(actor),
                started_tick,
                dedication_level: dedication,
                streak,
                input_purities: InputPurities::new(&purities).unwrap(),
                catalyst,
            };
            // Quick-craft always yields a valid Standard item.
            let quick = quick_craft(&cfg, reg).unwrap();
            prop_assert!(quick.valid_with_rules(16, started_tick, reg));
            prop_assert_eq!(quick.tier, QualityTier::Standard);

            // Mastery session always finishes cleanly without bricking.
            let mut session = CraftSession::start(cfg, reg).unwrap();
            for (step, option, ticks) in actions {
                session.apply_step(step, option, reg).unwrap();
                session.tick(ticks);
            }
            let outcome = session.finish(reg).unwrap();
            let finish_tick = started_tick.saturating_add(u64::from(session.elapsed_ticks));
            prop_assert!(outcome.item.valid_with_rules(16, finish_tick, reg));
            prop_assert!(outcome.valid_with_rules(16, finish_tick, reg));
            prop_assert!(outcome.quality >= MIN_CRAFT_QUALITY && outcome.quality <= MAX_QUALITY);
            prop_assert!(outcome.purity <= MAX_PURITY);
        }

        #[test]
        fn proptest_canonical_serde_json_and_binary_roundtrip(
            recipe_id in arb_recipe(),
            actor in 0usize..8usize,
            started_tick in 0u64..100_000u64,
            dedication in 0u8..=100u8,
            streak in 0u8..=MAX_STREAK,
            purities in prop::collection::vec(0u8..=100u8, 0..=MAX_RECIPE_INPUTS),
            catalyst in arb_catalyst(),
            actions in prop::collection::vec((arb_non_terminal_step(), arb_option(), 0u16..=60u16), 0..15),
        ) {
            let reg = RulesRegistry::builtin();
            let cfg = CraftSessionConfig {
                recipe_id,
                maker_id: Maker::Actor(actor),
                started_tick,
                dedication_level: dedication,
                streak,
                input_purities: InputPurities::new(&purities).unwrap(),
                catalyst,
            };
            let mut session = CraftSession::start(cfg, reg).unwrap();
            for (step, option, ticks) in actions {
                session.apply_step(step, option, reg).unwrap();
                session.tick(ticks);
            }

            // Session JSON & positional binary round-trip (replay-only wire format).
            let s_json = serde_json::to_string(&session).unwrap();
            prop_assert_eq!(serde_json::from_str::<CraftSession>(&s_json).unwrap(), session);
            prop_assert!(!s_json.contains(r#""refinement_actions""#));
            prop_assert!(!s_json.contains(r#""impurity_bp""#));
            if session.streak == 0 {
                prop_assert!(!s_json.contains(r#""streak""#));
            }
            if session.catalyst.is_none() {
                prop_assert!(!s_json.contains(r#""catalyst""#));
            }
            if session.events().is_empty() {
                prop_assert!(!s_json.contains(r#""events""#));
            }
            if session.trailing_ticks() == 0 {
                prop_assert!(!s_json.contains(r#""trailing_ticks""#));
            }
            let s_bin = positional_binary::to_bytes(&session).unwrap();
            prop_assert_eq!(positional_binary::from_bytes::<CraftSession>(&s_bin).unwrap(), session);

            // Outcome JSON & positional binary round-trip.
            let outcome = session.finish(reg).unwrap();
            let o_json = serde_json::to_string(&outcome).unwrap();
            prop_assert_eq!(serde_json::from_str::<CraftOutcome>(&o_json).unwrap(), outcome);
            if outcome.maker_trait.is_none() {
                prop_assert!(!o_json.contains(r#""maker_trait""#));
            }
            if outcome.catalyst_used.is_none() {
                prop_assert!(!o_json.contains(r#""catalyst_used""#));
            }
            if !outcome.usable_as_dye_mordant {
                prop_assert!(!o_json.contains(r#""usable_as_dye_mordant""#));
            }
            let o_bin = positional_binary::to_bytes(&outcome).unwrap();
            prop_assert_eq!(positional_binary::from_bytes::<CraftOutcome>(&o_bin).unwrap(), outcome);
        }

        #[test]
        fn proptest_anti_laundering_zero_purity_inputs_never_exceed_cap(
            recipe_id in arb_recipe(),
            dedication in 0u8..=120u8,
            streak in 0u8..=10u8,
            input_count in 0usize..=MAX_RECIPE_INPUTS,
            actions in prop::collection::vec(
                (
                    prop_oneof![Just(CraftStep::Start), Just(CraftStep::Work), Just(CraftStep::Temper)],
                    arb_option(),
                    0u16..=150u16
                ),
                0..25
            ),
        ) {
            let reg = RulesRegistry::builtin();
            let zeros = vec![0u8; input_count];
            let cfg = CraftSessionConfig {
                recipe_id,
                maker_id: Maker::Actor(0),
                started_tick: 10,
                dedication_level: dedication,
                streak,
                input_purities: InputPurities::new(&zeros).unwrap(),
                catalyst: Catalyst::None,
            };
            let q = quick_craft(&cfg, reg).unwrap();
            prop_assert!(q.purity <= ANTI_LAUNDERING_BASE_CAP);

            let mut session = CraftSession::start(cfg, reg).unwrap();
            for (step, option, ticks) in actions {
                session.apply_step(step, option, reg).unwrap();
                session.tick(ticks);
            }
            prop_assert_eq!(session.refinement_actions, 0);
            let out = session.finish(reg).unwrap();
            prop_assert!(out.purity <= ANTI_LAUNDERING_BASE_CAP);
            prop_assert_eq!(out.item.purity, out.purity);
        }
    }
}
