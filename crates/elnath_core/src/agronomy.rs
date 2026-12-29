//! Compact 16-byte `#[repr(C)]`, `Copy` *Satoyama* tea garden plots with strict
//! `O(1)` bounded lazy wake catch-up, separate *kabuse*/*honzu* shade-cloth tier
//! tracking for L-theanine grading, and cozy zero-death recovery (Polymath 78).
//!
//! All state transitions are exact composable pure-integer daily transitions
//! stepped up to fixed-point convergence with an `O(1)` bounded fast-forward,
//! guaranteeing bit-for-bit partition equivalence
//! (`advance_days(a) + advance_days(b) == advance_days(a + b)`), zero floats,
//! zero wall-clock queries, and checked deserialization
//! (`#[serde(try_from = "RawTeaPlot", into = "RawTeaPlot")]` +
//! `#[serde(deny_unknown_fields)]`).

use crate::{MAX_PURITY, MAX_QUALITY};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Basis-point ceiling (`10_000 bp = 100.00%`).
pub const BPS_MAX: u16 = 10_000;

/// Full 4-season phenology cycle length in world days (`4 x 16 = 64` days,
/// aligning with 16-day *Shincha* spring flush windows).
pub const SEASON_CYCLE_DAYS: u32 = 64;

/// Length of each season in world days (`Spring`, `Summer`, `Autumn`, `Winter`).
pub const DAYS_PER_SEASON: u32 = 16;

/// Maximum tracked consecutive shade-cloth days (`4` weeks of *honzu* shading).
pub const MAX_SHADE_COVER_DAYS: u8 = 28;

/// Minimum shade basis points for *kabuse* (half-shade) cultivation (`50%`).
pub const KABUSE_SHADE_MIN_BP: u16 = 5_000;

/// Minimum shade basis points for *honzu* (heavy reed-mat) *tencha*/*gyokuro*
/// cultivation (`75%`).
pub const HONZU_SHADE_MIN_BP: u16 = 7_500;

/// Minimum shade-cover days required for *kabusecha* grading.
pub const KABUSE_MIN_DAYS: u8 = 7;

/// Minimum shade-cover days required for *tencha*/*gyokuro* grading.
pub const HONZU_MIN_DAYS: u8 = 14;

/// Minimum soil moisture basis points retained by terraced *Satoyama* loam
/// (subsoil/dew floor so plots enter cozy dormancy instead of dying).
pub const MIN_SOIL_MOISTURE_BP: u16 = 1_500;

/// Moisture threshold below which a tea shrub rests in [`GrowthStage::Dormant`].
pub const DORMANT_MOISTURE_BP: u16 = 2_000;

/// Natural *chagusaba* grass-mulch humus equilibrium baseline (`50%`).
pub const HUMUS_BASELINE_BP: u16 = 5_000;

/// Floor on soil fertility (`20%`) so no plot can ever be permanently bricked.
pub const MIN_FERTILITY_BP: u16 = 2_000;

/// Flush readiness threshold (`2_500 bp`) separating `Seedling` from `Vegetative`.
pub const VEGETATIVE_THRESHOLD_BP: u16 = 2_500;

/// Flush readiness threshold (`6_500 bp`) separating `Vegetative` from `Budding`.
pub const BUDDING_THRESHOLD_BP: u16 = 6_500;

/// Flush readiness threshold (`9_500 bp`) for [`GrowthStage::FlushReady`].
pub const FLUSH_READY_THRESHOLD_BP: u16 = 9_500;

/// Residual flush readiness retained immediately after a clean harvest.
pub const POST_HARVEST_READINESS_BP: u16 = 1_500;

/// Fertility consumed by a full flush harvest (clamped to [`MIN_FERTILITY_BP`]).
pub const HARVEST_FERTILITY_COST_BP: u16 = 800;

/// Excess untended days after flush readiness before a shrub becomes
/// [`GrowthStage::Overgrown`] (recoverable via [`TeaPlot::prune`]).
pub const OVERGROWN_NEGLECT_DAYS: u8 = 28;

/// Daily moisture gap closure numerator (`1/5 = 20%` per day, exact integer ceiling).
const MOISTURE_STEP_NUM: u32 = 1;
/// Daily moisture gap closure denominator.
const MOISTURE_STEP_DEN: u32 = 5;

/// Daily humus recovery & dormant readiness recede numerator (`2/25 = 8%` per day).
const SLOW_STEP_NUM: u32 = 2;
/// Daily humus recovery & dormant readiness recede denominator.
const SLOW_STEP_DEN: u32 = 25;

/// Deterministic Japanese tea cultivars for *Satoyama* terraced plots.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Cultivar {
    /// Classic hardy *sencha* cultivar with balanced sun clarity.
    Yabukita = 0,
    /// Uji shade-responsive *tencha* / matcha cultivar.
    Samidori = 1,
    /// Prized *gyokuro* cultivar maximizing L-theanine umami under *honzu* shade.
    Gokou = 2,
    /// Early-budding *shincha* cultivar with brisk spring flush vigor.
    Asatsuyu = 3,
}

impl Cultivar {
    /// All cultivars in canonical discriminant order.
    pub const ALL: [Self; 4] = [Self::Yabukita, Self::Samidori, Self::Gokou, Self::Asatsuyu];

    /// Base daily flush readiness gain in basis points under ideal sun/moisture.
    const fn base_daily_growth_bp(self) -> u16 {
        match self {
            Self::Yabukita => 720,
            Self::Samidori => 660,
            Self::Gokou => 620,
            Self::Asatsuyu => 780,
        }
    }

    /// Extra quality points earned when cultivated under full *honzu* shade.
    const fn honzu_affinity_bonus(self) -> u8 {
        match self {
            Self::Yabukita => 2,
            Self::Samidori => 5,
            Self::Gokou => 6,
            Self::Asatsuyu => 4,
        }
    }

    /// Baseline sun-grown L-theanine in basis points.
    const fn base_theanine_bp(self) -> u16 {
        match self {
            Self::Yabukita => 3_600,
            Self::Samidori => 4_200,
            Self::Gokou => 4_500,
            Self::Asatsuyu => 4_300,
        }
    }

    /// Preferred *honzu* heavy-shade harvest style for this cultivar.
    const fn honzu_style(self) -> TeaStyle {
        match self {
            Self::Gokou | Self::Asatsuyu => TeaStyle::Gyokuro,
            Self::Samidori | Self::Yabukita => TeaStyle::Tencha,
        }
    }
}

/// Non-destructive lifecycle stages of a *Satoyama* tea shrub.
///
/// By design there is no `Dead` or `Withered` variant: neglected or cold plots
/// enter [`GrowthStage::Dormant`] or [`GrowthStage::Overgrown`] and recover
/// cleanly via pruning, watering, or warm rain.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum GrowthStage {
    /// Newly planted tea shrub establishing roots.
    Seedling = 0,
    /// Healthy leafy bush accumulating flush vigor.
    Vegetative = 1,
    /// Tender new shoots (*shinme*) emerging; ideal window to apply shade cloth.
    Budding = 2,
    /// Full flush ready for first-grade harvest.
    FlushReady = 3,
    /// Cozy winter or dry-spell rest; never dies, wakes cleanly on warmth/water.
    Dormant = 4,
    /// Untended wild hedge; yields rustic *bancha* or prunes cleanly to `Vegetative`.
    Overgrown = 5,
}

impl GrowthStage {
    /// All stages in canonical discriminant order.
    pub const ALL: [Self; 6] = [
        Self::Seedling,
        Self::Vegetative,
        Self::Budding,
        Self::FlushReady,
        Self::Dormant,
        Self::Overgrown,
    ];

    /// Every stage is alive and recoverable under cozy *Satoyama* rules.
    pub const fn is_alive(self) -> bool {
        true
    }

    /// Returns `true` if the plot can currently be harvested.
    pub const fn is_harvestable(self) -> bool {
        matches!(self, Self::FlushReady | Self::Overgrown)
    }
}

/// Graded tea leaf style produced when harvesting a [`TeaPlot`].
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TeaStyle {
    /// Rustic late/unpruned harvest from an [`GrowthStage::Overgrown`] hedge.
    Bancha = 0,
    /// Crisp sun-grown steamed green tea.
    Sencha = 1,
    /// Half-shaded (*kabuse*) sweet green tea.
    Kabusecha = 2,
    /// Heavy *honzu*-shaded leaf destined for stone-milled matcha.
    Tencha = 3,
    /// Heavy *honzu*-shaded jewel-dew umami leaf.
    Gyokuro = 4,
}

/// Deterministic integer harvest report from [`TeaPlot::harvest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarvestYield {
    pub cultivar: Cultivar,
    pub style: TeaStyle,
    /// Graded quality (`0..=MAX_QUALITY`, where `MAX_QUALITY == 100`).
    pub quality: u8,
    /// Graded purity (`0..=MAX_PURITY`, where `MAX_PURITY == 100`), mapping
    /// shade-preserved L-theanine into `elnath_core` item purity.
    pub purity: u8,
    /// Leaf L-theanine (umami) concentration in basis points (`0..=10_000`).
    pub l_theanine_bp: u16,
    /// Leaf catechin/tannin (astringency) concentration in basis points (`0..=10_000`).
    pub tannin_bp: u16,
    /// Leaf bundle count harvested from this plot (`1..=5`).
    pub bundles: u8,
}

/// Typed validation and gameplay errors for [`TeaPlot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgronomyError {
    BasisPointsOutOfRange {
        field: &'static str,
        value: u16,
    },
    ShadeCoverDaysOutOfRange {
        field: &'static str,
        value: u8,
        max: u8,
    },
    HeavyShadeExceedsHalfShade {
        heavy_shade_days: u8,
        half_shade_days: u8,
    },
    HarvestableStageBelowReadiness {
        stage: GrowthStage,
        flush_readiness_bp: u16,
        min_readiness_bp: u16,
    },
    NotReadyToHarvest {
        stage: GrowthStage,
    },
}

impl fmt::Display for AgronomyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::BasisPointsOutOfRange { field, value } => {
                write!(
                    f,
                    "tea plot field `{field}` value {value} exceeds {BPS_MAX}"
                )
            }
            Self::ShadeCoverDaysOutOfRange { field, value, max } => {
                write!(f, "tea plot `{field}` value {value} exceeds max {max}")
            }
            Self::HeavyShadeExceedsHalfShade {
                heavy_shade_days,
                half_shade_days,
            } => {
                write!(
                    f,
                    "tea plot `heavy_shade_days` ({heavy_shade_days}) exceeds `half_shade_days` ({half_shade_days})"
                )
            }
            Self::HarvestableStageBelowReadiness {
                stage,
                flush_readiness_bp,
                min_readiness_bp,
            } => {
                write!(
                    f,
                    "tea plot stage {stage:?} requires `flush_readiness_bp` >= {min_readiness_bp}, got {flush_readiness_bp}"
                )
            }
            Self::NotReadyToHarvest { stage } => {
                write!(f, "tea plot in stage {stage:?} is not ready to harvest")
            }
        }
    }
}

impl std::error::Error for AgronomyError {}

/// Unchecked wire mirror used by `#[serde(try_from = "RawTeaPlot", into = "RawTeaPlot")]`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTeaPlot {
    last_updated_day: u32,
    moisture_bp: u16,
    shade_bp: u16,
    fertility_bp: u16,
    flush_readiness_bp: u16,
    cultivar: Cultivar,
    stage: GrowthStage,
    half_shade_days: u8,
    heavy_shade_days: u8,
    neglect_days: u8,
}

const fn pack_cultivar_stage(cultivar: Cultivar, stage: GrowthStage) -> u8 {
    (cultivar as u8) | ((stage as u8) << 4)
}

const fn unpack_cultivar(packed: u8) -> Cultivar {
    match packed & 0x0F {
        0 => Cultivar::Yabukita,
        1 => Cultivar::Samidori,
        2 => Cultivar::Gokou,
        _ => Cultivar::Asatsuyu,
    }
}

const fn unpack_stage(packed: u8) -> GrowthStage {
    match packed >> 4 {
        0 => GrowthStage::Seedling,
        1 => GrowthStage::Vegetative,
        2 => GrowthStage::Budding,
        3 => GrowthStage::FlushReady,
        4 => GrowthStage::Dormant,
        _ => GrowthStage::Overgrown,
    }
}

/// Compact 16-byte `#[repr(C)]`, `Copy` *Satoyama* tea plot.
///
/// Exact layout (0 bytes padding):
/// - `0..4`: `last_updated_day: u32`
/// - `4..6`: `moisture_bp: u16` (`0..=10_000`)
/// - `6..8`: `shade_bp: u16` (`0..=10_000`)
/// - `8..10`: `fertility_bp: u16` (`0..=10_000`)
/// - `10..12`: `flush_readiness_bp: u16` (`0..=10_000`)
/// - `12`: `cultivar_and_stage: u8` (low nibble [`Cultivar`], high nibble [`GrowthStage`])
/// - `13`: `half_shade_days: u8` (`0..=28`, consecutive days at `>= KABUSE_SHADE_MIN_BP`)
/// - `14`: `heavy_shade_days: u8` (`0..=28`, consecutive days at `>= HONZU_SHADE_MIN_BP`)
/// - `15`: `neglect_days: u8` (`0..=255`, untended active days after flush readiness)
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawTeaPlot", into = "RawTeaPlot")]
pub struct TeaPlot {
    last_updated_day: u32,
    moisture_bp: u16,
    shade_bp: u16,
    fertility_bp: u16,
    flush_readiness_bp: u16,
    cultivar_and_stage: u8,
    half_shade_days: u8,
    heavy_shade_days: u8,
    neglect_days: u8,
}

const _: () = assert!(std::mem::size_of::<TeaPlot>() == 16);
const _: () = assert!(std::mem::align_of::<TeaPlot>() == 4);

impl From<TeaPlot> for RawTeaPlot {
    fn from(plot: TeaPlot) -> Self {
        Self {
            last_updated_day: plot.last_updated_day,
            moisture_bp: plot.moisture_bp,
            shade_bp: plot.shade_bp,
            fertility_bp: plot.fertility_bp,
            flush_readiness_bp: plot.flush_readiness_bp,
            cultivar: plot.cultivar(),
            stage: plot.stage(),
            half_shade_days: plot.half_shade_days,
            heavy_shade_days: plot.heavy_shade_days,
            neglect_days: plot.neglect_days,
        }
    }
}

impl TryFrom<RawTeaPlot> for TeaPlot {
    type Error = AgronomyError;

    fn try_from(raw: RawTeaPlot) -> Result<Self, Self::Error> {
        Self::from_parts(
            raw.last_updated_day,
            raw.moisture_bp,
            raw.shade_bp,
            raw.fertility_bp,
            raw.flush_readiness_bp,
            raw.cultivar,
            raw.stage,
            raw.half_shade_days,
            raw.heavy_shade_days,
            raw.neglect_days,
        )
    }
}

impl TeaPlot {
    /// Plants a new healthy tea seedling on `planted_day`.
    pub const fn new(cultivar: Cultivar, planted_day: u32) -> Self {
        Self {
            last_updated_day: planted_day,
            moisture_bp: 5_500,
            shade_bp: 0,
            fertility_bp: 6_000,
            flush_readiness_bp: 0,
            cultivar_and_stage: pack_cultivar_stage(cultivar, GrowthStage::Seedling),
            half_shade_days: 0,
            heavy_shade_days: 0,
            neglect_days: 0,
        }
    }

    /// Checked constructor validating all basis-point bounds (`0..=10_000`),
    /// consecutive shade-tier day bounds (`0..=MAX_SHADE_COVER_DAYS`,
    /// `heavy_shade_days <= half_shade_days`), and harvestable stage readiness
    /// (`FlushReady` / `Overgrown` require `flush_readiness_bp >= FLUSH_READY_THRESHOLD_BP`).
    #[allow(clippy::too_many_arguments)]
    pub const fn from_parts(
        last_updated_day: u32,
        moisture_bp: u16,
        shade_bp: u16,
        fertility_bp: u16,
        flush_readiness_bp: u16,
        cultivar: Cultivar,
        stage: GrowthStage,
        half_shade_days: u8,
        heavy_shade_days: u8,
        neglect_days: u8,
    ) -> Result<Self, AgronomyError> {
        if moisture_bp > BPS_MAX {
            return Err(AgronomyError::BasisPointsOutOfRange {
                field: "moisture_bp",
                value: moisture_bp,
            });
        }
        if shade_bp > BPS_MAX {
            return Err(AgronomyError::BasisPointsOutOfRange {
                field: "shade_bp",
                value: shade_bp,
            });
        }
        if fertility_bp > BPS_MAX {
            return Err(AgronomyError::BasisPointsOutOfRange {
                field: "fertility_bp",
                value: fertility_bp,
            });
        }
        if flush_readiness_bp > BPS_MAX {
            return Err(AgronomyError::BasisPointsOutOfRange {
                field: "flush_readiness_bp",
                value: flush_readiness_bp,
            });
        }
        if half_shade_days > MAX_SHADE_COVER_DAYS {
            return Err(AgronomyError::ShadeCoverDaysOutOfRange {
                field: "half_shade_days",
                value: half_shade_days,
                max: MAX_SHADE_COVER_DAYS,
            });
        }
        if heavy_shade_days > MAX_SHADE_COVER_DAYS {
            return Err(AgronomyError::ShadeCoverDaysOutOfRange {
                field: "heavy_shade_days",
                value: heavy_shade_days,
                max: MAX_SHADE_COVER_DAYS,
            });
        }
        if heavy_shade_days > half_shade_days {
            return Err(AgronomyError::HeavyShadeExceedsHalfShade {
                heavy_shade_days,
                half_shade_days,
            });
        }
        if stage.is_harvestable() && flush_readiness_bp < FLUSH_READY_THRESHOLD_BP {
            return Err(AgronomyError::HarvestableStageBelowReadiness {
                stage,
                flush_readiness_bp,
                min_readiness_bp: FLUSH_READY_THRESHOLD_BP,
            });
        }
        Ok(Self {
            last_updated_day,
            moisture_bp,
            shade_bp,
            fertility_bp,
            flush_readiness_bp,
            cultivar_and_stage: pack_cultivar_stage(cultivar, stage),
            half_shade_days,
            heavy_shade_days,
            neglect_days,
        })
    }

    pub const fn last_updated_day(self) -> u32 {
        self.last_updated_day
    }

    pub const fn moisture_bp(self) -> u16 {
        self.moisture_bp
    }

    pub const fn shade_bp(self) -> u16 {
        self.shade_bp
    }

    pub const fn fertility_bp(self) -> u16 {
        self.fertility_bp
    }

    pub const fn flush_readiness_bp(self) -> u16 {
        self.flush_readiness_bp
    }

    pub const fn cultivar(self) -> Cultivar {
        unpack_cultivar(self.cultivar_and_stage)
    }

    pub const fn stage(self) -> GrowthStage {
        unpack_stage(self.cultivar_and_stage)
    }

    /// Consecutive qualifying days at half-shade or heavier (`>= KABUSE_SHADE_MIN_BP`).
    pub const fn half_shade_days(self) -> u8 {
        self.half_shade_days
    }

    /// Consecutive qualifying days at heavy *honzu* shade (`>= HONZU_SHADE_MIN_BP`).
    pub const fn heavy_shade_days(self) -> u8 {
        self.heavy_shade_days
    }

    /// Total consecutive qualifying shade-cover days (`>= KABUSE_SHADE_MIN_BP`).
    pub const fn shade_cover_days(self) -> u8 {
        self.half_shade_days
    }

    pub const fn neglect_days(self) -> u8 {
        self.neglect_days
    }

    const fn set_stage(&mut self, stage: GrowthStage) {
        self.cultivar_and_stage = pack_cultivar_stage(self.cultivar(), stage);
    }

    /// Always `true`: *Satoyama* tea shrubs rest or overgrow when neglected and
    /// never permanently die.
    pub const fn is_alive(self) -> bool {
        self.stage().is_alive()
    }

    const fn same_state_ignoring_day(self, other: Self) -> bool {
        self.moisture_bp == other.moisture_bp
            && self.shade_bp == other.shade_bp
            && self.fertility_bp == other.fertility_bp
            && self.flush_readiness_bp == other.flush_readiness_bp
            && self.cultivar_and_stage == other.cultivar_and_stage
            && self.half_shade_days == other.half_shade_days
            && self.heavy_shade_days == other.heavy_shade_days
            && self.neglect_days == other.neglect_days
    }

    const fn only_neglect_advancing(self, prev: Self) -> bool {
        self.moisture_bp == prev.moisture_bp
            && self.shade_bp == prev.shade_bp
            && self.fertility_bp == prev.fertility_bp
            && self.flush_readiness_bp == prev.flush_readiness_bp
            && self.half_shade_days == prev.half_shade_days
            && self.heavy_shade_days == prev.heavy_shade_days
            && self.flush_readiness_bp >= FLUSH_READY_THRESHOLD_BP
            && matches!(
                self.stage(),
                GrowthStage::FlushReady | GrowthStage::Overgrown
            )
            && self.neglect_days > prev.neglect_days
    }

    /// Applies one exact composable integer day transition under fixed
    /// `(season, is_winter, target_moisture, shade)`.
    fn step_one_day(&mut self, season: u32, is_winter: bool, target_moisture: u16, shade: u16) {
        // 1. Monotonic integer moisture step toward rain-fed + shade-retentive target.
        self.moisture_bp = step_toward_bp(
            self.moisture_bp,
            target_moisture,
            MOISTURE_STEP_NUM,
            MOISTURE_STEP_DEN,
        );

        // 2. Separate consecutive qualifying shade-tier tracking.
        self.shade_bp = shade;
        if shade >= KABUSE_SHADE_MIN_BP {
            self.half_shade_days = self
                .half_shade_days
                .saturating_add(1)
                .min(MAX_SHADE_COVER_DAYS);
        } else {
            self.half_shade_days = 0;
        }
        if shade >= HONZU_SHADE_MIN_BP {
            self.heavy_shade_days = self
                .heavy_shade_days
                .saturating_add(1)
                .min(MAX_SHADE_COVER_DAYS);
        } else {
            self.heavy_shade_days = 0;
        }

        // 3. Monotonic chagusaba humus recovery toward sustainable baseline.
        if self.fertility_bp < HUMUS_BASELINE_BP {
            self.fertility_bp = step_toward_bp(
                self.fertility_bp,
                HUMUS_BASELINE_BP,
                SLOW_STEP_NUM,
                SLOW_STEP_DEN,
            );
        }
        self.fertility_bp = self.fertility_bp.clamp(MIN_FERTILITY_BP, BPS_MAX);

        // 4. Cozy dormancy on winter or drought (zero death; gentle readiness recede;
        //    never accumulates post-flush neglect while dormant).
        if is_winter || self.moisture_bp < DORMANT_MOISTURE_BP {
            self.set_stage(GrowthStage::Dormant);
            if self.flush_readiness_bp > POST_HARVEST_READINESS_BP {
                self.flush_readiness_bp = step_toward_bp(
                    self.flush_readiness_bp,
                    POST_HARVEST_READINESS_BP,
                    SLOW_STEP_NUM,
                    SLOW_STEP_DEN,
                );
            }
            if self.flush_readiness_bp < FLUSH_READY_THRESHOLD_BP {
                self.neglect_days = 0;
            }
            return;
        }

        // 5. Active growing season: exact daily flush readiness and post-flush neglect.
        let was_ready = self.flush_readiness_bp >= FLUSH_READY_THRESHOLD_BP;
        let daily_rate_bp = daily_flush_rate_bp(
            self.cultivar(),
            season,
            self.moisture_bp,
            self.fertility_bp,
            shade,
        );
        self.flush_readiness_bp = self
            .flush_readiness_bp
            .saturating_add(daily_rate_bp)
            .min(BPS_MAX);

        if was_ready {
            self.neglect_days = self.neglect_days.saturating_add(1);
        } else {
            self.neglect_days = 0;
        }

        if self.flush_readiness_bp >= FLUSH_READY_THRESHOLD_BP
            && (self.neglect_days >= OVERGROWN_NEGLECT_DAYS
                || matches!(self.stage(), GrowthStage::Overgrown))
        {
            self.set_stage(GrowthStage::Overgrown);
        } else {
            self.set_stage(stage_for_readiness(self.flush_readiness_bp, self.stage()));
        }
    }

    /// Strict `O(1)`-bounded lazy wake catch-up over `elapsed_days` (`0..=u32::MAX`)
    /// with bit-for-bit partition equivalence:
    /// `advance_days(a); advance_days(b) == advance_days(a.saturating_add(b))`.
    ///
    /// Executes exact composable single-day transitions until every moisture,
    /// shade, fertility, and readiness variable converges to its monotonic fixed
    /// point (bounded by <= 130 steps regardless of `elapsed_days`), then
    /// fast-forwards any remaining post-flush neglect in `O(1)`.
    pub fn advance_days(
        &mut self,
        elapsed_days: u32,
        season_day: u32,
        rainfall_bp: u16,
        shade_bp: u16,
    ) {
        if elapsed_days == 0 {
            return;
        }

        let rain = rainfall_bp.min(BPS_MAX);
        let shade = shade_bp.min(BPS_MAX);

        self.last_updated_day = self.last_updated_day.saturating_add(elapsed_days);

        let shade_retention = shade / 5;
        let rain_contribution = (u32::from(rain) * 4 / 5) as u16;
        let target_moisture = MIN_SOIL_MOISTURE_BP
            .saturating_add(rain_contribution)
            .saturating_add(shade_retention)
            .min(BPS_MAX);

        let day_in_year = season_day % SEASON_CYCLE_DAYS;
        let season = day_in_year / DAYS_PER_SEASON;
        let is_winter = season == 3;

        let mut remaining = elapsed_days;
        while remaining > 0 {
            let prev = *self;
            self.step_one_day(season, is_winter, target_moisture, shade);
            remaining -= 1;

            if self.same_state_ignoring_day(prev) {
                break;
            }

            if self.only_neglect_advancing(prev) {
                let add = remaining.min(u32::from(u8::MAX)) as u8;
                self.neglect_days = self.neglect_days.saturating_add(add);
                if self.neglect_days >= OVERGROWN_NEGLECT_DAYS {
                    self.set_stage(GrowthStage::Overgrown);
                }
                break;
            }
        }
    }

    /// Waters the plot, clearing neglect and waking a [`GrowthStage::Dormant`]
    /// shrub cleanly once soil moisture reaches [`DORMANT_MOISTURE_BP`].
    pub fn water(&mut self, amount_bp: u16) {
        self.moisture_bp = self.moisture_bp.saturating_add(amount_bp).min(BPS_MAX);
        self.neglect_days = 0;
        if self.stage() == GrowthStage::Dormant && self.moisture_bp >= DORMANT_MOISTURE_BP {
            self.set_stage(stage_for_readiness(
                self.flush_readiness_bp,
                GrowthStage::Vegetative,
            ));
        }
    }

    /// Applies traditional *chagusaba* grass mulch, enriching soil fertility.
    pub fn mulch_chagusaba(&mut self, fertility_boost_bp: u16) {
        self.fertility_bp = self
            .fertility_bp
            .saturating_add(fertility_boost_bp)
            .min(BPS_MAX);
        self.neglect_days = 0;
    }

    /// Adjusts the *kabuse*/*honzu* overhead shade cloth (`0..=10_000 bp`).
    pub fn set_shade(&mut self, shade_bp: u16) {
        self.shade_bp = shade_bp.min(BPS_MAX);
    }

    /// Prunes an [`GrowthStage::Overgrown`] or [`GrowthStage::Dormant`] hedge
    /// back into tidy [`GrowthStage::Vegetative`] growth, composting trimmings
    /// into a modest humus boost.
    pub fn prune(&mut self) {
        self.neglect_days = 0;
        self.fertility_bp = self.fertility_bp.saturating_add(500).min(BPS_MAX);
        self.flush_readiness_bp = self.flush_readiness_bp.min(BUDDING_THRESHOLD_BP);
        let next_stage = if self.moisture_bp < DORMANT_MOISTURE_BP {
            GrowthStage::Dormant
        } else {
            GrowthStage::Vegetative
        };
        self.set_stage(next_stage);
    }

    /// Previews the deterministic [`HarvestYield`] for the current state without
    /// mutating the plot.
    pub fn preview_harvest(self) -> Result<HarvestYield, AgronomyError> {
        let stage = self.stage();
        if !stage.is_harvestable() {
            return Err(AgronomyError::NotReadyToHarvest { stage });
        }

        let cultivar = self.cultivar();
        let style = classify_style(self);

        // Base quality in `24..=76` from moisture, fertility, and flush readiness,
        // intentionally leaving headroom up to `MAX_QUALITY (100)` so shaded
        // kabusecha / tencha / gyokuro always outscores identically tended sencha.
        let moisture_term = u32::from(self.moisture_bp) * 18 / u32::from(BPS_MAX);
        let fertility_term = u32::from(self.fertility_bp) * 20 / u32::from(BPS_MAX);
        let readiness_term = u32::from(self.flush_readiness_bp) * 14 / u32::from(BPS_MAX);
        let base_quality = (24 + moisture_term + fertility_term + readiness_term).min(76) as u8;

        // Shade-cloth L-theanine / tannin trade-off (pure integer):
        // Shade prevents L-theanine from photolyzing into bitter catechins.
        // Only consecutive qualifying days for the graded tier contribute.
        let qualifying_days = match style {
            TeaStyle::Tencha | TeaStyle::Gyokuro => self.heavy_shade_days,
            TeaStyle::Kabusecha | TeaStyle::Sencha | TeaStyle::Bancha => self.half_shade_days,
        };
        let effective_shade_bp = match style {
            TeaStyle::Kabusecha => self.shade_bp.min(HONZU_SHADE_MIN_BP.saturating_sub(1)),
            _ => self.shade_bp,
        };
        let shade_factor_bp = (u32::from(effective_shade_bp) * u32::from(qualifying_days))
            / u32::from(MAX_SHADE_COVER_DAYS);
        let base_theanine = u32::from(cultivar.base_theanine_bp());
        let l_theanine_bp = match style {
            TeaStyle::Bancha => (base_theanine * 6 / 10).min(u32::from(BPS_MAX)) as u16,
            TeaStyle::Sencha => {
                (base_theanine + shade_factor_bp / 8).min(u32::from(BPS_MAX)) as u16
            }
            TeaStyle::Kabusecha => {
                (base_theanine + 1_400 + shade_factor_bp / 3).min(u32::from(BPS_MAX)) as u16
            }
            TeaStyle::Tencha => {
                (base_theanine + 2_600 + shade_factor_bp / 2).min(u32::from(BPS_MAX)) as u16
            }
            TeaStyle::Gyokuro => {
                (base_theanine + 3_000 + shade_factor_bp / 2).min(u32::from(BPS_MAX)) as u16
            }
        };

        let tannin_bp = match style {
            TeaStyle::Bancha => 6_200,
            TeaStyle::Sencha => {
                let sun = u32::from(BPS_MAX - self.shade_bp);
                (3_600 + sun * 3 / 10).min(u32::from(BPS_MAX)) as u16
            }
            TeaStyle::Kabusecha => 3_200u16.saturating_sub((shade_factor_bp / 8) as u16),
            TeaStyle::Tencha => 2_200u16.saturating_sub((shade_factor_bp / 10) as u16),
            TeaStyle::Gyokuro => 1_900u16.saturating_sub((shade_factor_bp / 10) as u16),
        };

        let affinity = cultivar.honzu_affinity_bonus();
        let quality = match style {
            TeaStyle::Bancha => (u16::from(base_quality) * 7 / 10).max(20) as u8,
            TeaStyle::Sencha => base_quality,
            TeaStyle::Kabusecha => base_quality.saturating_add(8).min(MAX_QUALITY),
            TeaStyle::Tencha => base_quality
                .saturating_add(14)
                .saturating_add(affinity)
                .min(MAX_QUALITY),
            TeaStyle::Gyokuro => base_quality
                .saturating_add(16)
                .saturating_add(affinity)
                .min(MAX_QUALITY),
        };

        let purity = ((u32::from(l_theanine_bp) * u32::from(MAX_PURITY)) / u32::from(BPS_MAX))
            .min(u32::from(MAX_PURITY)) as u8;

        let bundles = match style {
            TeaStyle::Bancha => 4,
            TeaStyle::Sencha => 3 + u8::from(self.fertility_bp >= 7_000),
            TeaStyle::Kabusecha => 3,
            TeaStyle::Tencha | TeaStyle::Gyokuro => 2 + u8::from(self.fertility_bp >= 8_000),
        };

        Ok(HarvestYield {
            cultivar,
            style,
            quality,
            purity,
            l_theanine_bp,
            tannin_bp,
            bundles,
        })
    }

    /// Harvests the plot and resets it cleanly to [`GrowthStage::Vegetative`]
    /// for the next flush.
    pub fn harvest(&mut self, current_day: u32) -> Result<HarvestYield, AgronomyError> {
        let report = self.preview_harvest()?;
        self.set_stage(GrowthStage::Vegetative);
        self.flush_readiness_bp = POST_HARVEST_READINESS_BP;
        self.half_shade_days = 0;
        self.heavy_shade_days = 0;
        self.neglect_days = 0;
        self.fertility_bp = self
            .fertility_bp
            .saturating_sub(HARVEST_FERTILITY_COST_BP)
            .max(MIN_FERTILITY_BP);
        self.last_updated_day = self.last_updated_day.max(current_day);
        Ok(report)
    }
}

/// Moves `current` one exact composable integer day closer to `target` by
/// `ceil(|target - current| * num / den)`, guaranteeing monotonic fixed-point
/// convergence without stalling.
const fn step_toward_bp(current: u16, target: u16, num: u32, den: u32) -> u16 {
    if current == target {
        return target;
    }
    if current < target {
        let diff = (target - current) as u32;
        let step = (diff * num).div_ceil(den) as u16;
        let next = current.saturating_add(step);
        if next > target { target } else { next }
    } else {
        let diff = (current - target) as u32;
        let step = (diff * num).div_ceil(den) as u16;
        let next = current.saturating_sub(step);
        if next < target { target } else { next }
    }
}

/// Daily flush readiness gain in basis points (pure integer, zero overflow).
fn daily_flush_rate_bp(
    cultivar: Cultivar,
    season: u32,
    moisture_bp: u16,
    fertility_bp: u16,
    shade_bp: u16,
) -> u16 {
    let base = u32::from(cultivar.base_daily_growth_bp());
    // Spring (*Shincha*) = 125%, Summer = 100%, Autumn = 85%.
    let season_mult: u32 = match season {
        0 => 125,
        1 => 100,
        _ => 85,
    };
    // Moisture factor: `60..=115%` across `2_000..=10_000 bp`.
    let moisture_mult: u32 = 60 + (u32::from(moisture_bp) * 55) / u32::from(BPS_MAX);
    // Fertility factor: `70..=120%` across `0..=10_000 bp`.
    let fertility_mult: u32 = 70 + (u32::from(fertility_bp) * 50) / u32::from(BPS_MAX);
    // Heavy shade slightly slows leaf expansion (`80..=100%`) as in real gyokuro.
    let shade_mult: u32 = 100 - (u32::from(shade_bp) * 20) / u32::from(BPS_MAX);

    let scaled = base
        .saturating_mul(season_mult)
        .saturating_mul(moisture_mult)
        / 10_000;
    let scaled = scaled
        .saturating_mul(fertility_mult)
        .saturating_mul(shade_mult)
        / 10_000;
    scaled.clamp(120, 2_000) as u16
}

const fn stage_for_readiness(readiness_bp: u16, current: GrowthStage) -> GrowthStage {
    if readiness_bp >= FLUSH_READY_THRESHOLD_BP {
        GrowthStage::FlushReady
    } else if readiness_bp >= BUDDING_THRESHOLD_BP {
        GrowthStage::Budding
    } else if readiness_bp >= VEGETATIVE_THRESHOLD_BP || !matches!(current, GrowthStage::Seedling) {
        GrowthStage::Vegetative
    } else {
        GrowthStage::Seedling
    }
}

const fn classify_style(plot: TeaPlot) -> TeaStyle {
    if matches!(plot.stage(), GrowthStage::Overgrown) {
        return TeaStyle::Bancha;
    }
    if plot.shade_bp >= HONZU_SHADE_MIN_BP && plot.heavy_shade_days >= HONZU_MIN_DAYS {
        plot.cultivar().honzu_style()
    } else if plot.shade_bp >= KABUSE_SHADE_MIN_BP && plot.half_shade_days >= KABUSE_MIN_DAYS {
        TeaStyle::Kabusecha
    } else {
        TeaStyle::Sencha
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn moisture_rounds_rain_and_shade_separately_before_gap_closure() {
        for (rain, shade, expected) in [
            (4993, 4, (1, 5498, 4)),
            (4994, 0, (1, 5499, 0)),
            (4999, 4, (1, 5499, 4)),
            (4999, 5, (1, 5500, 5)),
            (5000, 0, (1, 5500, 0)),
            (5001, 4, (1, 5500, 4)),
            (5002, 0, (1, 5501, 0)),
            (5007, 4, (1, 5501, 4)),
            (5008, 0, (1, 5502, 0)),
            (65535, 65535, (1, 6400, 10000)),
        ] {
            let mut plot = TeaPlot::new(Cultivar::Yabukita, 0);
            assert_eq!(
                (plot.last_updated_day(), plot.moisture_bp(), plot.shade_bp()),
                (0, 5500, 0)
            );
            plot.advance_days(1, 0, rain, shade);
            assert_eq!(
                (plot.last_updated_day(), plot.moisture_bp(), plot.shade_bp()),
                expected,
                "rain={rain}, shade={shade}"
            );
        }
    }

    fn assert_plot_invariants(plot: TeaPlot) {
        assert!(plot.is_alive());
        assert!(plot.moisture_bp() <= BPS_MAX);
        assert!(plot.shade_bp() <= BPS_MAX);
        assert!(plot.fertility_bp() <= BPS_MAX);
        assert!(plot.flush_readiness_bp() <= BPS_MAX);
        assert!(plot.half_shade_days() <= MAX_SHADE_COVER_DAYS);
        assert!(plot.heavy_shade_days() <= plot.half_shade_days());
        assert_eq!(plot.shade_cover_days(), plot.half_shade_days());
        if plot.stage().is_harvestable() {
            assert!(plot.flush_readiness_bp() >= FLUSH_READY_THRESHOLD_BP);
        }
    }

    fn arb_valid_stage_and_readiness() -> impl Strategy<Value = (GrowthStage, u16)> {
        prop_oneof![
            4 => (
                prop_oneof![
                    Just(GrowthStage::Seedling),
                    Just(GrowthStage::Vegetative),
                    Just(GrowthStage::Budding),
                    Just(GrowthStage::Dormant),
                ],
                0u16..=BPS_MAX,
            ),
            2 => (
                prop_oneof![Just(GrowthStage::FlushReady), Just(GrowthStage::Overgrown)],
                FLUSH_READY_THRESHOLD_BP..=BPS_MAX,
            ),
        ]
    }

    #[test]
    fn tea_plot_is_exact_16_bytes_repr_c_and_copy() {
        assert_eq!(std::mem::size_of::<TeaPlot>(), 16);
        assert_eq!(std::mem::align_of::<TeaPlot>(), 4);
        let plot = TeaPlot::new(Cultivar::Gokou, 10);
        let copy = plot;
        assert_eq!(plot, copy);
    }

    #[test]
    fn advance_days_u32_max_is_o1_overflow_free_and_recoverable() {
        // Drought + winter jump of u32::MAX days -> Dormant, never dead, recovers cleanly.
        let mut dry = TeaPlot::new(Cultivar::Yabukita, 1_000);
        dry.advance_days(u32::MAX, 52, 0, 0);
        assert_plot_invariants(dry);
        assert_eq!(dry.last_updated_day(), u32::MAX);
        assert_eq!(dry.stage(), GrowthStage::Dormant);
        assert!(dry.is_alive());

        // Recover cleanly via watering + pruning + spring growth.
        dry.water(5_000);
        dry.prune();
        assert_eq!(dry.stage(), GrowthStage::Vegetative);
        dry.advance_days(15, 5, 7_000, 0);
        assert_eq!(dry.stage(), GrowthStage::FlushReady);
        let harvest = dry.harvest(u32::MAX).unwrap();
        assert_eq!(harvest.style, TeaStyle::Sencha);

        // Rainy spring jump of u32::MAX days -> Overgrown, never dead, recovers cleanly.
        let mut wild = TeaPlot::new(Cultivar::Samidori, 0);
        wild.advance_days(u32::MAX, 4, 8_000, 0);
        assert_plot_invariants(wild);
        assert_eq!(wild.stage(), GrowthStage::Overgrown);
        assert!(wild.is_alive());

        // Overgrown can either be rustic-harvested as Bancha or pruned cleanly.
        let rustic = wild.preview_harvest().unwrap();
        assert_eq!(rustic.style, TeaStyle::Bancha);
        wild.prune();
        assert_eq!(wild.stage(), GrowthStage::Vegetative);
        wild.advance_days(16, 8, 7_000, 8_500);
        assert_eq!(wild.stage(), GrowthStage::FlushReady);
        let refined = wild.harvest(u32::MAX).unwrap();
        assert_eq!(refined.style, TeaStyle::Tencha);
        assert!(refined.quality > rustic.quality);
    }

    #[test]
    fn shade_grown_tencha_and_gyokuro_outscore_sun_grown_sencha() {
        for cultivar in Cultivar::ALL {
            let mut sun = TeaPlot::new(cultivar, 0);
            let mut kabuse = TeaPlot::new(cultivar, 0);
            let mut honzu = TeaPlot::new(cultivar, 0);

            // Identical rain & spring season; only overhead shade differs.
            sun.advance_days(18, 6, 7_000, 1_000);
            kabuse.advance_days(18, 6, 7_000, 6_000);
            honzu.advance_days(18, 6, 7_000, 8_500);

            assert_eq!(sun.stage(), GrowthStage::FlushReady);
            assert_eq!(kabuse.stage(), GrowthStage::FlushReady);
            assert_eq!(honzu.stage(), GrowthStage::FlushReady);

            let y_sun = sun.harvest(18).unwrap();
            let y_kabuse = kabuse.harvest(18).unwrap();
            let y_honzu = honzu.harvest(18).unwrap();

            assert_eq!(y_sun.style, TeaStyle::Sencha);
            assert_eq!(y_kabuse.style, TeaStyle::Kabusecha);
            assert!(matches!(
                y_honzu.style,
                TeaStyle::Tencha | TeaStyle::Gyokuro
            ));

            assert!(
                y_kabuse.quality > y_sun.quality,
                "{cultivar:?}: kabuse quality {} must beat sencha {}",
                y_kabuse.quality,
                y_sun.quality
            );
            assert!(
                y_honzu.quality > y_kabuse.quality,
                "{cultivar:?}: honzu quality {} must beat kabuse {}",
                y_honzu.quality,
                y_kabuse.quality
            );
            assert!(y_honzu.l_theanine_bp > y_sun.l_theanine_bp);
            assert!(y_honzu.purity > y_sun.purity);
            assert!(y_sun.tannin_bp > y_honzu.tannin_bp);
            assert!(y_honzu.quality <= MAX_QUALITY);
            assert!(y_honzu.purity <= MAX_PURITY);
        }
    }

    #[test]
    fn checked_deserialization_rejects_out_of_range_unknown_fields_and_invalid_enums() {
        let valid = TeaPlot::new(Cultivar::Gokou, 42);
        let json = serde_json::to_string(&valid).unwrap();
        let decoded: TeaPlot = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, valid);

        // Reject > 10_000 on every basis-point field.
        for bad_field in [
            "moisture_bp",
            "shade_bp",
            "fertility_bp",
            "flush_readiness_bp",
        ] {
            let mut val: serde_json::Value = serde_json::from_str(&json).unwrap();
            val[bad_field] = serde_json::json!(BPS_MAX + 1);
            let err = serde_json::from_value::<TeaPlot>(val).unwrap_err();
            assert!(
                err.to_string().contains(bad_field),
                "unexpected error for {bad_field}: {err}"
            );
        }

        // Reject half_shade_days / heavy_shade_days > MAX_SHADE_COVER_DAYS
        // and heavy_shade_days > half_shade_days.
        for bad_days_field in ["half_shade_days", "heavy_shade_days"] {
            let mut bad_days: serde_json::Value = serde_json::from_str(&json).unwrap();
            bad_days[bad_days_field] = serde_json::json!(MAX_SHADE_COVER_DAYS + 1);
            assert!(serde_json::from_value::<TeaPlot>(bad_days).is_err());
        }
        let mut inverted_shade: serde_json::Value = serde_json::from_str(&json).unwrap();
        inverted_shade["half_shade_days"] = serde_json::json!(5);
        inverted_shade["heavy_shade_days"] = serde_json::json!(6);
        assert!(serde_json::from_value::<TeaPlot>(inverted_shade).is_err());

        // Reject unknown field (`deny_unknown_fields`).
        let mut extra: serde_json::Value = serde_json::from_str(&json).unwrap();
        extra["cheat_multiplier"] = serde_json::json!(99);
        assert!(serde_json::from_value::<TeaPlot>(extra).is_err());

        // Reject invalid cultivar enum.
        let mut bad_cultivar: serde_json::Value = serde_json::from_str(&json).unwrap();
        bad_cultivar["cultivar"] = serde_json::json!("DeadBush");
        assert!(serde_json::from_value::<TeaPlot>(bad_cultivar).is_err());

        // Reject invalid stage enum (including non-existent "Dead" state).
        let mut bad_stage: serde_json::Value = serde_json::from_str(&json).unwrap();
        bad_stage["stage"] = serde_json::json!("Dead");
        assert!(serde_json::from_value::<TeaPlot>(bad_stage).is_err());
    }

    #[test]
    fn harvestable_stages_require_flush_readiness_in_from_parts_and_serde() {
        let base_json = serde_json::to_string(&TeaPlot::new(Cultivar::Yabukita, 12)).unwrap();

        for stage in [GrowthStage::FlushReady, GrowthStage::Overgrown] {
            for readiness in [
                0,
                POST_HARVEST_READINESS_BP,
                BUDDING_THRESHOLD_BP,
                FLUSH_READY_THRESHOLD_BP - 1,
            ] {
                let err = TeaPlot::from_parts(
                    12,
                    6_000,
                    0,
                    6_000,
                    readiness,
                    Cultivar::Yabukita,
                    stage,
                    0,
                    0,
                    0,
                )
                .unwrap_err();
                assert_eq!(
                    err,
                    AgronomyError::HarvestableStageBelowReadiness {
                        stage,
                        flush_readiness_bp: readiness,
                        min_readiness_bp: FLUSH_READY_THRESHOLD_BP,
                    }
                );

                let mut raw: serde_json::Value = serde_json::from_str(&base_json).unwrap();
                raw["stage"] = serde_json::to_value(stage).unwrap();
                raw["flush_readiness_bp"] = serde_json::json!(readiness);
                let serde_err = serde_json::from_value::<TeaPlot>(raw).unwrap_err();
                assert!(
                    serde_err.to_string().contains("flush_readiness_bp"),
                    "unexpected serde error for {stage:?} at readiness {readiness}: {serde_err}"
                );
            }

            for readiness in [FLUSH_READY_THRESHOLD_BP, BPS_MAX] {
                let plot = TeaPlot::from_parts(
                    12,
                    6_000,
                    0,
                    6_000,
                    readiness,
                    Cultivar::Yabukita,
                    stage,
                    0,
                    0,
                    0,
                )
                .unwrap();
                assert_plot_invariants(plot);
                assert!(plot.preview_harvest().is_ok());

                let mut raw: serde_json::Value = serde_json::from_str(&base_json).unwrap();
                raw["moisture_bp"] = serde_json::json!(6_000);
                raw["stage"] = serde_json::to_value(stage).unwrap();
                raw["flush_readiness_bp"] = serde_json::json!(readiness);
                let decoded: TeaPlot = serde_json::from_value(raw).unwrap();
                assert_eq!(decoded, plot);
                assert!(decoded.preview_harvest().is_ok());
            }
        }

        // Non-harvestable stages remain valid below FLUSH_READY_THRESHOLD_BP and
        // continue to reject preview_harvest().
        for stage in [
            GrowthStage::Seedling,
            GrowthStage::Vegetative,
            GrowthStage::Budding,
            GrowthStage::Dormant,
        ] {
            let plot =
                TeaPlot::from_parts(12, 6_000, 0, 6_000, 0, Cultivar::Yabukita, stage, 0, 0, 0)
                    .unwrap();
            assert_plot_invariants(plot);
            assert_eq!(
                plot.preview_harvest().unwrap_err(),
                AgronomyError::NotReadyToHarvest { stage }
            );
        }
    }

    #[test]
    fn zero_elapsed_days_is_strictly_idempotent() {
        let mut plot = TeaPlot::new(Cultivar::Asatsuyu, 7);
        let before = plot;
        plot.advance_days(0, 12, 9_999, 9_999);
        assert_eq!(plot, before);
    }

    #[test]
    fn yabukita_12_day_jump_matches_twelve_single_day_steps_bit_for_bit() {
        let mut single_jump = TeaPlot::new(Cultivar::Yabukita, 0);
        single_jump.advance_days(12, 0, 4_000, 0);

        let mut twelve_steps = TeaPlot::new(Cultivar::Yabukita, 0);
        for _ in 0..12 {
            twelve_steps.advance_days(1, 0, 4_000, 0);
        }

        assert_eq!(single_jump, twelve_steps);
        assert_eq!(
            single_jump.stage().is_harvestable(),
            twelve_steps.stage().is_harvestable()
        );
        assert_eq!(
            single_jump.flush_readiness_bp(),
            twelve_steps.flush_readiness_bp()
        );
    }

    #[test]
    fn dormancy_does_not_accumulate_neglect_on_immature_seedling() {
        // Winter dormancy for 28 days, then 1 warm rainy spring day.
        let mut winter_seedling = TeaPlot::new(Cultivar::Yabukita, 0);
        winter_seedling.advance_days(28, 52, 5_000, 0);
        assert_plot_invariants(winter_seedling);
        assert_eq!(winter_seedling.stage(), GrowthStage::Dormant);
        assert_eq!(winter_seedling.neglect_days(), 0);
        assert!(winter_seedling.flush_readiness_bp() < FLUSH_READY_THRESHOLD_BP);

        winter_seedling.advance_days(1, 4, 7_000, 0);
        assert_plot_invariants(winter_seedling);
        assert_ne!(winter_seedling.stage(), GrowthStage::Overgrown);
        assert!(!winter_seedling.stage().is_harvestable());
        assert_eq!(winter_seedling.neglect_days(), 0);
        assert!(winter_seedling.preview_harvest().is_err());

        // Drought dormancy for 28 days, then watering + 1 warm rainy spring day.
        let mut dry_seedling = TeaPlot::new(Cultivar::Yabukita, 0);
        dry_seedling.advance_days(28, 4, 0, 0);
        assert_plot_invariants(dry_seedling);
        assert_eq!(dry_seedling.stage(), GrowthStage::Dormant);
        assert_eq!(dry_seedling.neglect_days(), 0);

        dry_seedling.advance_days(1, 4, 8_000, 0);
        assert_plot_invariants(dry_seedling);
        assert_ne!(dry_seedling.stage(), GrowthStage::Overgrown);
        assert!(!dry_seedling.stage().is_harvestable());
        assert_eq!(dry_seedling.neglect_days(), 0);
        assert!(dry_seedling.preview_harvest().is_err());

        // Neglect DOES accumulate once flush readiness is reached, entering
        // Overgrown only on the 28th untended day after flush readiness.
        let mut mature = TeaPlot::new(Cultivar::Yabukita, 0);
        while mature.stage() != GrowthStage::FlushReady {
            mature.advance_days(1, 4, 7_000, 0);
        }
        assert_eq!(mature.neglect_days(), 0);
        mature.advance_days(u32::from(OVERGROWN_NEGLECT_DAYS - 1), 4, 7_000, 0);
        assert_eq!(mature.stage(), GrowthStage::FlushReady);
        assert_eq!(mature.neglect_days(), OVERGROWN_NEGLECT_DAYS - 1);
        mature.advance_days(1, 4, 7_000, 0);
        assert_eq!(mature.stage(), GrowthStage::Overgrown);
        assert_eq!(mature.neglect_days(), OVERGROWN_NEGLECT_DAYS);
    }

    #[test]
    fn half_shade_exposure_plus_set_shade_does_not_qualify_for_heavy_shade_grading() {
        for cultivar in Cultivar::ALL {
            let mut plot = TeaPlot::new(cultivar, 0);
            // Grow under half-shade (6000 bp) until FlushReady with >= 14 half-shade days.
            plot.advance_days(18, 6, 7_000, 6_000);
            assert_plot_invariants(plot);
            assert_eq!(plot.stage(), GrowthStage::FlushReady);
            assert!(plot.half_shade_days() >= HONZU_MIN_DAYS);
            assert_eq!(plot.heavy_shade_days(), 0);

            // Switching shade cloth to 7500 bp immediately before harvest must NOT
            // grant heavy-shade Tencha/Gyokuro grading.
            plot.set_shade(HONZU_SHADE_MIN_BP);
            let report = plot.preview_harvest().unwrap();
            assert_eq!(
                report.style,
                TeaStyle::Kabusecha,
                "{cultivar:?}: 14+ days half-shade + set_shade(7500) must grade as Kabusecha, got {:?}",
                report.style
            );

            // Even 13 consecutive heavy-shade days is still insufficient for Honzu;
            // the 14th consecutive heavy-shade day unlocks Tencha/Gyokuro.
            let mut fresh = TeaPlot::new(cultivar, 0);
            fresh.advance_days(6, 6, 7_000, 6_000);
            fresh.advance_days(13, 6, 7_000, HONZU_SHADE_MIN_BP);
            assert_eq!(fresh.stage(), GrowthStage::FlushReady);
            assert_eq!(fresh.heavy_shade_days(), 13);
            assert_eq!(fresh.preview_harvest().unwrap().style, TeaStyle::Kabusecha);

            fresh.advance_days(1, 6, 7_000, HONZU_SHADE_MIN_BP);
            assert_eq!(fresh.heavy_shade_days(), 14);
            assert_eq!(
                fresh.preview_harvest().unwrap().style,
                cultivar.honzu_style()
            );

            // Dropping back to half-shade breaks the consecutive heavy-shade streak.
            fresh.advance_days(1, 6, 7_000, 6_000);
            assert_eq!(fresh.heavy_shade_days(), 0);
            assert!(fresh.half_shade_days() >= KABUSE_MIN_DAYS);
            fresh.set_shade(HONZU_SHADE_MIN_BP);
            assert_eq!(fresh.preview_harvest().unwrap().style, TeaStyle::Kabusecha);
        }
    }

    proptest! {
        #[test]
        fn prop_advance_days_partition_equivalence_exact(
            cultivar_idx in 0usize..4,
            planted_day in any::<u32>(),
            init_moisture in 0u16..=BPS_MAX,
            init_shade in 0u16..=BPS_MAX,
            init_fertility in 0u16..=BPS_MAX,
            (init_stage, init_readiness) in arb_valid_stage_and_readiness(),
            init_half in 0u8..=MAX_SHADE_COVER_DAYS,
            init_heavy_raw in 0u8..=MAX_SHADE_COVER_DAYS,
            init_neglect in any::<u8>(),
            a in prop_oneof![0u32..=64, 65u32..=512, any::<u32>()],
            b in prop_oneof![0u32..=64, 65u32..=512, any::<u32>()],
            season_day in any::<u32>(),
            rain in any::<u16>(),
            shade in any::<u16>(),
        ) {
            let init_heavy = init_heavy_raw.min(init_half);
            let start = TeaPlot::from_parts(
                planted_day,
                init_moisture,
                init_shade,
                init_fertility,
                init_readiness,
                Cultivar::ALL[cultivar_idx],
                init_stage,
                init_half,
                init_heavy,
                init_neglect,
            )
            .unwrap();

            let mut split = start;
            split.advance_days(a, season_day, rain, shade);
            split.advance_days(b, season_day, rain, shade);

            let mut combined = start;
            combined.advance_days(a.saturating_add(b), season_day, rain, shade);

            prop_assert_eq!(split, combined);
            assert_plot_invariants(combined);
        }

        #[test]
        fn prop_advance_days_matches_explicit_daily_stepping(
            cultivar_idx in 0usize..4,
            days in 0u32..=180,
            season_day in any::<u32>(),
            rain in any::<u16>(),
            shade in any::<u16>(),
        ) {
            let start = TeaPlot::new(Cultivar::ALL[cultivar_idx], 0);
            let mut batch = start;
            batch.advance_days(days, season_day, rain, shade);

            let mut stepped = start;
            for _ in 0..days {
                stepped.advance_days(1, season_day, rain, shade);
            }

            prop_assert_eq!(batch, stepped);
        }

        #[test]
        fn prop_advance_days_preserves_bounds_and_never_kills_plot(
            cultivar_idx in 0usize..4,
            planted_day in any::<u32>(),
            elapsed_a in any::<u32>(),
            elapsed_b in any::<u32>(),
            season_a in any::<u32>(),
            season_b in any::<u32>(),
            rain_a in any::<u16>(),
            rain_b in any::<u16>(),
            shade_a in any::<u16>(),
            shade_b in any::<u16>(),
        ) {
            let mut plot = TeaPlot::new(Cultivar::ALL[cultivar_idx], planted_day);
            plot.advance_days(elapsed_a, season_a, rain_a, shade_a);
            assert_plot_invariants(plot);

            plot.advance_days(elapsed_b, season_b, rain_b, shade_b);
            assert_plot_invariants(plot);

            // Any state after arbitrary elapsed jumps recovers cleanly to FlushReady.
            plot.water(8_000);
            plot.prune();
            plot.advance_days(20, 4, 7_500, 0);
            assert_plot_invariants(plot);
            prop_assert_eq!(plot.stage(), GrowthStage::FlushReady);
            let yield_rep = plot.harvest(u32::MAX).unwrap();
            prop_assert!(yield_rep.quality <= MAX_QUALITY);
            prop_assert!(yield_rep.purity <= MAX_PURITY);
        }

        #[test]
        fn prop_honzu_shade_always_beats_sun_sencha_under_matching_inputs(
            cultivar_idx in 0usize..4,
            moisture in 2_000u16..=BPS_MAX,
            fertility in MIN_FERTILITY_BP..=BPS_MAX,
            readiness in FLUSH_READY_THRESHOLD_BP..=BPS_MAX,
            sun_shade in 0u16..KABUSE_SHADE_MIN_BP,
            honzu_shade in HONZU_SHADE_MIN_BP..=BPS_MAX,
            honzu_days in HONZU_MIN_DAYS..=MAX_SHADE_COVER_DAYS,
        ) {
            let cultivar = Cultivar::ALL[cultivar_idx];
            let sun = TeaPlot::from_parts(
                10,
                moisture,
                sun_shade,
                fertility,
                readiness,
                cultivar,
                GrowthStage::FlushReady,
                0,
                0,
                0,
            )
            .unwrap();
            let honzu = TeaPlot::from_parts(
                10,
                moisture,
                honzu_shade,
                fertility,
                readiness,
                cultivar,
                GrowthStage::FlushReady,
                honzu_days,
                honzu_days,
                0,
            )
            .unwrap();

            let y_sun = sun.preview_harvest().unwrap();
            let y_honzu = honzu.preview_harvest().unwrap();
            prop_assert_eq!(y_sun.style, TeaStyle::Sencha);
            prop_assert!(matches!(y_honzu.style, TeaStyle::Tencha | TeaStyle::Gyokuro));
            prop_assert!(y_honzu.quality > y_sun.quality);
            prop_assert!(y_honzu.l_theanine_bp > y_sun.l_theanine_bp);
            prop_assert!(y_honzu.purity > y_sun.purity);
        }

        #[test]
        fn prop_serde_roundtrip_and_out_of_range_rejection(
            day in any::<u32>(),
            moisture in 0u16..=BPS_MAX,
            shade in 0u16..=BPS_MAX,
            fertility in 0u16..=BPS_MAX,
            (stage, readiness) in arb_valid_stage_and_readiness(),
            cultivar_idx in 0usize..4,
            half_days in 0u8..=MAX_SHADE_COVER_DAYS,
            heavy_days_raw in 0u8..=MAX_SHADE_COVER_DAYS,
            neglect in any::<u8>(),
            bad_bp in (BPS_MAX + 1)..=u16::MAX,
            immature_readiness in 0u16..FLUSH_READY_THRESHOLD_BP,
            harvestable_stage in prop_oneof![Just(GrowthStage::FlushReady), Just(GrowthStage::Overgrown)],
        ) {
            let heavy_days = heavy_days_raw.min(half_days);
            let plot = TeaPlot::from_parts(
                day,
                moisture,
                shade,
                fertility,
                readiness,
                Cultivar::ALL[cultivar_idx],
                stage,
                half_days,
                heavy_days,
                neglect,
            )
            .unwrap();
            let encoded = serde_json::to_string(&plot).unwrap();
            let decoded: TeaPlot = serde_json::from_str(&encoded).unwrap();
            prop_assert_eq!(decoded, plot);

            let mut corrupted: serde_json::Value = serde_json::from_str(&encoded).unwrap();
            corrupted["moisture_bp"] = serde_json::json!(bad_bp);
            prop_assert!(serde_json::from_value::<TeaPlot>(corrupted).is_err());

            let mut immature: serde_json::Value = serde_json::from_str(&encoded).unwrap();
            immature["stage"] = serde_json::to_value(harvestable_stage).unwrap();
            immature["flush_readiness_bp"] = serde_json::json!(immature_readiness);
            prop_assert!(serde_json::from_value::<TeaPlot>(immature).is_err());
        }
    }
}
