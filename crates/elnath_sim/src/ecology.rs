//! Compact 12-byte deterministic trophic ecology with exact `O(1)` lazy wake
//! catch-up for dormant regions.
//!
//! Each region's ecological state fits in a `#[repr(C)]`, `Copy`, 12-byte
//! [`RegionEcology`] value tracking four fixed-point basis-point stocks
//! (`flora_bp`, `prey_bp`, `predator_bp`, `soil_bp` in `0..=CAPACITY_BP`)
//! alongside `last_updated_day: u32`.
//!
//! Daily updates use unconditionally stable integer Beverton–Holt carrying
//! capacity dynamics coupled with saturating Holling Type III grazing and
//! predation. Dormant wake catch-up (`elapsed_days` up to `u32::MAX`) executes
//! in strictly bounded `O(1)` iterations with zero overflow and zero floats.

pub use elnath_worldgen::BiomeKind;
use serde::{Deserialize, Serialize};

/// Basis-point denominator and universal stock upper bound (`10_000` == 100%).
pub const CAPACITY_BP: u16 = 10_000;
/// `i128` view of [`CAPACITY_BP`] for overflow-free intermediate arithmetic.
const SCALE: i128 = CAPACITY_BP as i128;

/// Maximum exact daily iterations executed with fixed-point and Brent cycle
/// detection before falling back to bounded coarse acceleration.
const MAX_EXACT_STEPS: u32 = 2_048;
/// Number of coarse multi-day Beverton–Holt acceleration blocks for fallback.
const COARSE_BLOCKS: u32 = 16;
/// Number of exact daily settling steps run after coarse fallback.
const FINE_SETTLE_DAYS: u32 = 47;
/// Upper cap on effective compounded growth factor `(1 + r)^dt` in basis points
/// (`1_000_000_000` == 100,000x) to prevent `i128` overflow on arbitrarily large `dt`.
const MAX_COMPOUND_FACTOR_BP: i128 = 1_000_000_000;

/// Minimum effective carrying capacity floor so biomes never divide by zero.
const MIN_CAPACITY_BP: i128 = 500;
/// Minimum soil fertility floor even under sustained extreme over-harvest.
const MIN_SOIL_BP: i128 = 1_000;
/// Daily soil relaxation rate toward target fertility, in basis points (12%).
const SOIL_RELAX_BP: i128 = 1_200;

/// Refuge thresholds below which natural seedbank / neighbor recolonization
/// prevents permanent local extinction once harvest pressure ceases.
const REFUGE_FLORA_BP: i128 = 400;
const REFUGE_PREY_BP: i128 = 300;
const REFUGE_PREDATOR_BP: i128 = 200;
/// Daily natural recolonization inflows when below refuge and unharvested.
const RECOLONIZE_FLORA_BP: i128 = 40;
const RECOLONIZE_PREY_BP: i128 = 25;
const RECOLONIZE_PREDATOR_BP: i128 = 15;

/// Maximum daily grazing pressure at full prey saturation (bp of flora).
const MAX_GRAZING_BP: i128 = 650;
/// Holling Type III half-saturation constant for flora grazing (bp).
const FLORA_HALF_SAT_BP: i128 = 2_500;
/// Maximum daily predation pressure at full predator saturation (bp of prey).
const MAX_PREDATION_BP: i128 = 550;
/// Holling Type III half-saturation constant for prey predation (bp).
const PREY_HALF_SAT_BP: i128 = 2_200;

/// Phenology cycle period in simulation days (seasonal / salmon run pulse).
pub const PHENOLOGY_PERIOD_DAYS: u32 = 16;

/// Biome-specific carrying capacities, intrinsic daily growth rates, and
/// phenology pulse amplitude, all in integer basis points (`0..=CAPACITY_BP`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BiomeEcologyParams {
    pub soil_eq_bp: u16,
    pub flora_cap_bp: u16,
    pub prey_cap_bp: u16,
    pub predator_cap_bp: u16,
    pub flora_growth_bp: u16,
    pub prey_growth_bp: u16,
    pub predator_growth_bp: u16,
    pub phenology_amp_bp: u16,
}

impl BiomeEcologyParams {
    pub const fn for_biome(biome: BiomeKind) -> Self {
        match biome {
            BiomeKind::MeadowValley => Self {
                soil_eq_bp: 8_200,
                flora_cap_bp: 9_000,
                prey_cap_bp: 7_400,
                predator_cap_bp: 4_800,
                flora_growth_bp: 1_500,
                prey_growth_bp: 1_050,
                predator_growth_bp: 650,
                phenology_amp_bp: 500,
            },
            BiomeKind::HighlandPine => Self {
                soil_eq_bp: 6_600,
                flora_cap_bp: 7_800,
                prey_cap_bp: 6_000,
                predator_cap_bp: 5_200,
                flora_growth_bp: 1_150,
                prey_growth_bp: 850,
                predator_growth_bp: 600,
                phenology_amp_bp: 400,
            },
            BiomeKind::RiversideStone => Self {
                soil_eq_bp: 7_400,
                flora_cap_bp: 7_600,
                prey_cap_bp: 6_800,
                predator_cap_bp: 5_000,
                flora_growth_bp: 1_350,
                prey_growth_bp: 1_000,
                predator_growth_bp: 700,
                phenology_amp_bp: 900,
            },
            BiomeKind::CoastalMist => Self {
                soil_eq_bp: 7_800,
                flora_cap_bp: 8_400,
                prey_cap_bp: 6_600,
                predator_cap_bp: 4_600,
                flora_growth_bp: 1_400,
                prey_growth_bp: 950,
                predator_growth_bp: 620,
                phenology_amp_bp: 750,
            },
        }
    }
}

/// External daily harvest extraction rates in basis points (`0..=CAPACITY_BP`).
/// Biological stocks only. Ore and clay have no extraction channel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarvestPressure {
    pub flora_bp: u16,
    pub prey_bp: u16,
    pub predator_bp: u16,
}

impl HarvestPressure {
    /// Returns `true` when all daily harvest extraction rates are zero.
    pub const fn is_zero(&self) -> bool {
        self.flora_bp == 0 && self.prey_bp == 0 && self.predator_bp == 0
    }

    /// Returns `true` when every pressure field lies within `0..=CAPACITY_BP`.
    pub const fn within_bounds(&self) -> bool {
        self.flora_bp <= CAPACITY_BP
            && self.prey_bp <= CAPACITY_BP
            && self.predator_bp <= CAPACITY_BP
    }

    /// Accumulates flora extraction pressure in basis points, clamped to [`CAPACITY_BP`].
    pub fn add_flora_bp(&mut self, delta_bp: u16) {
        self.flora_bp = self.flora_bp.saturating_add(delta_bp).min(CAPACITY_BP);
    }
}

/// Zero-UI diegetic bioindicator tier derived from normalized trophic stocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AbundanceTier {
    Scarce,
    Sparse,
    Healthy,
    Lush,
}

impl AbundanceTier {
    pub const fn from_bp(value_bp: u16, cap_bp: u16) -> Self {
        let cap = if cap_bp == 0 { 1 } else { cap_bp as u32 };
        let pct = (value_bp as u32 * 100) / cap;
        if pct < 20 {
            Self::Scarce
        } else if pct < 50 {
            Self::Sparse
        } else if pct < 80 {
            Self::Healthy
        } else {
            Self::Lush
        }
    }
}

/// Diegetic regional bioindicators exposed to world rendering and ambient fauna.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BioIndicators {
    pub flora: AbundanceTier,
    pub prey: AbundanceTier,
    pub predator: AbundanceTier,
    pub soil: AbundanceTier,
}

/// Validation error returned when deserializing a [`RegionEcology`] whose
/// basis-point stock exceeds [`CAPACITY_BP`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StockOutOfRangeError {
    pub field: &'static str,
    pub value: u16,
}

impl std::fmt::Display for StockOutOfRangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ecology stock `{}` value {} exceeds CAPACITY_BP ({})",
            self.field, self.value, CAPACITY_BP
        )
    }
}

impl std::error::Error for StockOutOfRangeError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRegionEcology {
    flora_bp: u16,
    prey_bp: u16,
    predator_bp: u16,
    soil_bp: u16,
    last_updated_day: u32,
}

/// Compact 12-byte deterministic regional trophic state.
///
/// All four stock fields are normalized fixed-point basis points in
/// `0..=CAPACITY_BP` (`10_000` == 100%). Layout is fixed at 12 bytes with zero
/// padding under `#[repr(C)]`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawRegionEcology")]
pub struct RegionEcology {
    pub flora_bp: u16,
    pub prey_bp: u16,
    pub predator_bp: u16,
    pub soil_bp: u16,
    pub last_updated_day: u32,
}

impl TryFrom<RawRegionEcology> for RegionEcology {
    type Error = StockOutOfRangeError;

    fn try_from(raw: RawRegionEcology) -> Result<Self, Self::Error> {
        for (field, value) in [
            ("flora_bp", raw.flora_bp),
            ("prey_bp", raw.prey_bp),
            ("predator_bp", raw.predator_bp),
            ("soil_bp", raw.soil_bp),
        ] {
            if value > CAPACITY_BP {
                return Err(StockOutOfRangeError { field, value });
            }
        }
        Ok(Self {
            flora_bp: raw.flora_bp,
            prey_bp: raw.prey_bp,
            predator_bp: raw.predator_bp,
            soil_bp: raw.soil_bp,
            last_updated_day: raw.last_updated_day,
        })
    }
}

const _: () = assert!(std::mem::size_of::<RegionEcology>() == 12);

impl RegionEcology {
    /// Initializes a region at its natural undisturbed biome equilibrium on
    /// `day`.
    pub fn at_carrying_capacity(biome: BiomeKind, day: u32) -> Self {
        let params = BiomeEcologyParams::for_biome(biome);
        let mut state = Self {
            flora_bp: params.flora_cap_bp,
            prey_bp: params.prey_cap_bp,
            predator_bp: params.predator_cap_bp,
            soil_bp: params.soil_eq_bp,
            last_updated_day: 0,
        };
        // Settle onto the exact discrete coupled equilibrium in O(1).
        state.advance_days(1_000, biome, HarvestPressure::default());
        state.last_updated_day = day;
        state
    }

    /// Returns `true` when all four stocks lie within `[0, CAPACITY_BP]`.
    pub const fn within_bounds(&self) -> bool {
        self.flora_bp <= CAPACITY_BP
            && self.prey_bp <= CAPACITY_BP
            && self.predator_bp <= CAPACITY_BP
            && self.soil_bp <= CAPACITY_BP
    }

    /// Derives diegetic abundance tiers for zero-UI ecological feedback.
    pub const fn bioindicators(&self, biome: BiomeKind) -> BioIndicators {
        let params = BiomeEcologyParams::for_biome(biome);
        BioIndicators {
            flora: AbundanceTier::from_bp(self.flora_bp, params.flora_cap_bp),
            prey: AbundanceTier::from_bp(self.prey_bp, params.prey_cap_bp),
            predator: AbundanceTier::from_bp(self.predator_bp, params.predator_cap_bp),
            soil: AbundanceTier::from_bp(self.soil_bp, params.soil_eq_bp),
        }
    }

    /// Advances the regional ecology by `elapsed_days` in strictly bounded
    /// `O(1)` time (even for `u32::MAX`) while preserving exact equivalence
    /// with daily execution and discrete fixed points.
    ///
    /// Guarantees:
    /// - Zero integer overflow across all `elapsed_days: u32`.
    /// - Every stock remains within `0..=CAPACITY_BP`.
    /// - Exact daily execution with fixed-point, period-2, and zero-allocation
    ///   Brent cycle detection up to `MAX_EXACT_STEPS` (`2_048`) iterations.
    /// - Bounded fixed-point-preserving coarse fallback if a trajectory ever
    ///   exceeds `MAX_EXACT_STEPS` without reaching a fixed point or cycle.
    pub fn advance_days(
        &mut self,
        elapsed_days: u32,
        biome: BiomeKind,
        harvest_pressure: HarvestPressure,
    ) {
        let params = BiomeEcologyParams::for_biome(biome);
        let harvest = HarvestPressure {
            flora_bp: harvest_pressure.flora_bp.min(CAPACITY_BP),
            prey_bp: harvest_pressure.prey_bp.min(CAPACITY_BP),
            predator_bp: harvest_pressure.predator_bp.min(CAPACITY_BP),
        };
        self.clamp_stocks();

        if elapsed_days == 0 {
            return;
        }

        let max_exact = elapsed_days.min(MAX_EXACT_STEPS);
        let mut cur = self.stocks();
        let mut prev = cur;
        let mut tortoise = cur;
        let mut power: u32 = 1;
        let mut lambda: u32 = 0;
        let mut steps: u32 = 0;
        let mut resolved = false;

        while steps < max_exact {
            self.step_block(1, params, harvest);
            let next = self.stocks();
            steps += 1;

            // Exact period-1 discrete fixed point: all remaining days are no-ops.
            if next == cur {
                resolved = true;
                break;
            }
            // Exact period-2 cycle fast-path: prev -> cur -> prev.
            if steps >= 2 && next == prev {
                let remaining = elapsed_days - steps;
                if remaining % 2 == 1 {
                    self.set_stocks(cur);
                }
                resolved = true;
                break;
            }
            // Zero-allocation Brent cycle detection for arbitrary periods >= 3.
            lambda += 1;
            if next == tortoise {
                let rem = (elapsed_days - steps) % lambda;
                for _ in 0..rem {
                    self.step_block(1, params, harvest);
                }
                resolved = true;
                break;
            }
            if lambda == power {
                tortoise = next;
                power = power.saturating_mul(2);
                lambda = 0;
            }

            prev = cur;
            cur = next;
        }

        if !resolved && steps < elapsed_days {
            let remaining = elapsed_days - steps;
            let coarse_days = remaining.saturating_sub(FINE_SETTLE_DAYS);
            let base_dt = coarse_days / COARSE_BLOCKS;
            let extra = coarse_days % COARSE_BLOCKS;
            for block in 0..COARSE_BLOCKS {
                let dt = base_dt + u32::from(block < extra);
                if dt == 0 {
                    continue;
                }
                let before = self.stocks();
                self.step_block(dt, params, harvest);
                if self.stocks() == before {
                    break;
                }
            }
            let settle_days = remaining - coarse_days;
            for _ in 0..settle_days {
                let before = self.stocks();
                self.step_block(1, params, harvest);
                if self.stocks() == before {
                    break;
                }
            }
        }

        self.last_updated_day = self.last_updated_day.saturating_add(elapsed_days);
        self.clamp_stocks();
    }

    const fn stocks(&self) -> (u16, u16, u16, u16) {
        (self.flora_bp, self.prey_bp, self.predator_bp, self.soil_bp)
    }

    fn set_stocks(&mut self, stocks: (u16, u16, u16, u16)) {
        self.flora_bp = stocks.0;
        self.prey_bp = stocks.1;
        self.predator_bp = stocks.2;
        self.soil_bp = stocks.3;
    }

    fn clamp_stocks(&mut self) {
        self.flora_bp = self.flora_bp.min(CAPACITY_BP);
        self.prey_bp = self.prey_bp.min(CAPACITY_BP);
        self.predator_bp = self.predator_bp.min(CAPACITY_BP);
        self.soil_bp = self.soil_bp.min(CAPACITY_BP);
    }

    /// Executes one exact (`dt == 1`) or analytically compounded (`dt > 1`)
    /// Beverton–Holt + Holling-III trophic step.
    fn step_block(&mut self, dt: u32, params: BiomeEcologyParams, harvest: HarvestPressure) {
        let flora = i128::from(self.flora_bp);
        let prey = i128::from(self.prey_bp);
        let predator = i128::from(self.predator_bp);
        let soil = i128::from(self.soil_bp);

        let h_flora = i128::from(harvest.flora_bp);
        let h_prey = i128::from(harvest.prey_bp);
        let h_pred = i128::from(harvest.predator_bp);

        // 1. Soil relaxation toward equilibrium (penalized by flora extraction,
        //    enriched mildly by standing flora litter).
        let soil_target =
            (i128::from(params.soil_eq_bp) + flora / 16 - h_flora / 4).clamp(MIN_SOIL_BP, SCALE);
        let soil_retain = compound_decay_bp(SOIL_RELAX_BP, dt);
        let next_soil =
            (soil_target + ((soil - soil_target) * soil_retain) / SCALE).clamp(MIN_SOIL_BP, SCALE);

        // 2. Flora: Beverton–Holt growth coupled with Holling Type III grazing
        //    and harvest extraction.
        let k_flora = ((i128::from(params.flora_cap_bp) * (5_000 + next_soil / 2)) / SCALE)
            .clamp(MIN_CAPACITY_BP, i128::from(params.flora_cap_bp));
        let mut flora_seed = flora;
        if h_flora == 0 && flora_seed < REFUGE_FLORA_BP {
            flora_seed = (flora_seed + RECOLONIZE_FLORA_BP)
                .min(REFUGE_FLORA_BP)
                .min(k_flora);
        }
        let grazing_rate = holling_type_iii(flora_seed, FLORA_HALF_SAT_BP, prey, MAX_GRAZING_BP);
        let flora_loss_bp = (grazing_rate + h_flora).min(SCALE);
        let next_flora = beverton_holt_with_loss(
            flora_seed,
            k_flora,
            i128::from(params.flora_growth_bp),
            flora_loss_bp,
            dt,
        );

        // 3. Prey: Beverton–Holt growth toward flora-scaled carrying capacity,
        //    coupled with Holling Type III predation and harvest pressure.
        let flora_ratio_bp = ((next_flora * SCALE) / k_flora.max(1)).clamp(0, SCALE);
        let k_prey =
            ((i128::from(params.prey_cap_bp) * (2_000 + (8_000 * flora_ratio_bp) / SCALE)) / SCALE)
                .clamp(MIN_CAPACITY_BP, i128::from(params.prey_cap_bp));
        let mut prey_seed = prey;
        if h_prey == 0 && next_flora >= 1_500 && prey_seed < REFUGE_PREY_BP {
            prey_seed = (prey_seed + RECOLONIZE_PREY_BP)
                .min(REFUGE_PREY_BP)
                .min(k_prey);
        }
        let predation_rate =
            holling_type_iii(prey_seed, PREY_HALF_SAT_BP, predator, MAX_PREDATION_BP);
        let prey_loss_bp = (predation_rate + h_prey).min(SCALE);
        let next_prey = beverton_holt_with_loss(
            prey_seed,
            k_prey,
            i128::from(params.prey_growth_bp),
            prey_loss_bp,
            dt,
        );

        // 4. Predators: Beverton–Holt growth toward prey-scaled carrying capacity,
        //    coupled with harvest pressure.
        let prey_ratio_bp = ((next_prey * SCALE) / k_prey.max(1)).clamp(0, SCALE);
        let k_pred = ((i128::from(params.predator_cap_bp)
            * (1_500 + (8_500 * prey_ratio_bp) / SCALE))
            / SCALE)
            .clamp(MIN_CAPACITY_BP, i128::from(params.predator_cap_bp));
        let mut pred_seed = predator;
        if h_pred == 0 && next_prey >= 2_000 && pred_seed < REFUGE_PREDATOR_BP {
            pred_seed = (pred_seed + RECOLONIZE_PREDATOR_BP)
                .min(REFUGE_PREDATOR_BP)
                .min(k_pred);
        }
        let next_pred = beverton_holt_with_loss(
            pred_seed,
            k_pred,
            i128::from(params.predator_growth_bp),
            h_pred,
            dt,
        );

        self.soil_bp = next_soil as u16;
        self.flora_bp = next_flora as u16;
        self.prey_bp = next_prey as u16;
        self.predator_bp = next_pred as u16;
    }
}

/// Deterministic 16-day seasonal / salmon phenology pulse in signed basis points
/// (`-amp..=+amp`) for a given simulation day and biome.
pub const fn phenology_pulse_bp(day: u32, biome: BiomeKind) -> i16 {
    let amp = BiomeEcologyParams::for_biome(biome).phenology_amp_bp as i32;
    let phase = (day % PHENOLOGY_PERIOD_DAYS) as i32;
    // Symmetric integer triangle wave peaking at phase == 8 and troughing at 0.
    let dist_from_mid = if phase <= 8 { phase } else { 16 - phase };
    // Maps 0..=8 linearly onto -4..=+4.
    let signed_quarter = dist_from_mid - 4;
    ((amp * signed_quarter) / 4) as i16
}

/// Exact analytical `dt`-fold iterate of the coupled Beverton–Holt + mortality
/// Möbius map:
/// `x_{t+1} = s * (lambda * x_t) / (1 + ((lambda - 1) / K) * x_t)`,
/// where `lambda = 1 + growth_bp / 10_000` and `s = 1 - loss_bp / 10_000`.
fn beverton_holt_with_loss(
    stock: i128,
    capacity: i128,
    growth_bp: i128,
    loss_bp: i128,
    dt: u32,
) -> i128 {
    if stock <= 0 || capacity <= 0 || dt == 0 {
        return stock.clamp(0, SCALE);
    }
    let survive = (SCALE - loss_bp).clamp(0, SCALE);
    if survive == 0 {
        return 0;
    }
    let lambda = SCALE + growth_bp.max(0);
    let num_one = lambda * stock * capacity;
    let den_one = SCALE * capacity + growth_bp.max(0) * stock;
    let grown_one = if den_one <= 0 {
        capacity
    } else {
        (num_one + den_one / 2) / den_one
    };
    let one_day = ((grown_one * survive + SCALE / 2) / SCALE).clamp(0, SCALE);
    if dt == 1 || growth_bp <= 0 || one_day == stock {
        return one_day;
    }

    let net_factor_bp = (lambda * survive) / SCALE;
    if net_factor_bp == 0 {
        return 0;
    }
    if net_factor_bp > SCALE {
        let r_net = net_factor_bp - SCALE;
        let x_star = ((capacity * r_net + growth_bp / 2) / growth_bp).clamp(1, capacity);
        let pow = compound_growth_bp(r_net, dt);
        if pow >= MAX_COMPOUND_FACTOR_BP {
            return x_star.clamp(0, SCALE);
        }
        let num = pow * stock * x_star;
        let den = SCALE * x_star + (pow - SCALE) * stock;
        if den <= 0 {
            x_star.clamp(0, SCALE)
        } else {
            ((num + den / 2) / den).clamp(0, SCALE)
        }
    } else if net_factor_bp == SCALE {
        let dt_c = i128::from(dt.min(1_000_000));
        let num = SCALE * stock * capacity;
        let den = SCALE * capacity + dt_c * growth_bp * stock;
        if den <= 0 {
            0
        } else {
            ((num + den / 2) / den).clamp(0, SCALE)
        }
    } else {
        let d_net = SCALE - net_factor_bp;
        let pow = compound_decay_bp(d_net, dt);
        if pow == 0 {
            return 0;
        }
        let geom_bp = ((SCALE - pow) * SCALE) / d_net;
        let num = pow * stock * capacity;
        let den = SCALE * capacity + (growth_bp * geom_bp * stock) / SCALE;
        if den <= 0 {
            0
        } else {
            ((num + den / 2) / den).clamp(0, SCALE)
        }
    }
}

/// Holling Type III saturating per-capita mortality rate in basis points:
/// `max_rate * (consumer / SCALE) * (prey^2 / (prey^2 + half_sat^2))`.
fn holling_type_iii(prey: i128, half_sat: i128, consumer: i128, max_rate_bp: i128) -> i128 {
    if prey <= 0 || consumer <= 0 || max_rate_bp <= 0 {
        return 0;
    }
    let p2 = prey * prey;
    let h2 = half_sat * half_sat;
    let denom = p2 + h2;
    if denom <= 0 {
        return 0;
    }
    let sat_bp = (p2 * SCALE) / denom;
    let rate = (max_rate_bp * consumer * sat_bp) / (SCALE * SCALE);
    rate.clamp(0, SCALE)
}

/// Computes `(1 + rate_bp / 10_000)^dt` scaled by `10_000`, capped at
/// [`MAX_COMPOUND_FACTOR_BP`] in `O(log dt)` (<= 32 squarings).
fn compound_growth_bp(rate_bp: i128, mut dt: u32) -> i128 {
    if dt == 0 || rate_bp <= 0 {
        return SCALE;
    }
    let mut base = (SCALE + rate_bp).min(MAX_COMPOUND_FACTOR_BP);
    let mut acc = SCALE;
    while dt > 0 {
        if dt & 1 == 1 {
            acc = ((acc * base) / SCALE).min(MAX_COMPOUND_FACTOR_BP);
            if acc >= MAX_COMPOUND_FACTOR_BP {
                return MAX_COMPOUND_FACTOR_BP;
            }
        }
        dt >>= 1;
        if dt > 0 {
            base = ((base * base) / SCALE).min(MAX_COMPOUND_FACTOR_BP);
        }
    }
    acc
}

/// Computes `(1 - rate_bp / 10_000)^dt` scaled by `10_000` in `O(log dt)`
/// (<= 32 squarings), returning `0..=SCALE`.
fn compound_decay_bp(rate_bp: i128, mut dt: u32) -> i128 {
    if dt == 0 || rate_bp <= 0 {
        return SCALE;
    }
    if rate_bp >= SCALE {
        return 0;
    }
    let mut base = SCALE - rate_bp;
    let mut acc = SCALE;
    while dt > 0 {
        if dt & 1 == 1 {
            acc = (acc * base) / SCALE;
            if acc == 0 {
                return 0;
            }
        }
        dt >>= 1;
        if dt > 0 {
            base = (base * base) / SCALE;
            if base == 0 {
                return 0;
            }
        }
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::digest;
    use proptest::prelude::*;

    fn biome_strategy() -> impl Strategy<Value = BiomeKind> {
        prop_oneof![
            Just(BiomeKind::MeadowValley),
            Just(BiomeKind::HighlandPine),
            Just(BiomeKind::RiversideStone),
            Just(BiomeKind::CoastalMist),
        ]
    }

    #[test]
    fn region_ecology_is_exact_12_bytes() {
        assert_eq!(std::mem::size_of::<RegionEcology>(), 12);
        assert_eq!(std::mem::align_of::<RegionEcology>(), 4);
    }

    #[test]
    fn carrying_capacity_is_stable_across_short_and_millennial_wakes() {
        for biome in BiomeKind::ALL {
            let eq = RegionEcology::at_carrying_capacity(biome, 10);
            assert!(eq.within_bounds());
            assert!(eq.flora_bp >= 4_000);
            assert!(eq.prey_bp >= 3_000);
            assert!(eq.predator_bp >= 2_000);

            let mut after_one = eq;
            after_one.advance_days(1, biome, HarvestPressure::default());
            assert_eq!(after_one.flora_bp, eq.flora_bp);
            assert_eq!(after_one.prey_bp, eq.prey_bp);
            assert_eq!(after_one.predator_bp, eq.predator_bp);
            assert_eq!(after_one.soil_bp, eq.soil_bp);
            assert_eq!(after_one.last_updated_day, 11);

            let mut after_thousand = eq;
            after_thousand.advance_days(1_000, biome, HarvestPressure::default());
            assert_eq!(after_thousand.flora_bp, eq.flora_bp);
            assert_eq!(after_thousand.prey_bp, eq.prey_bp);
            assert_eq!(after_thousand.predator_bp, eq.predator_bp);
            assert_eq!(after_thousand.soil_bp, eq.soil_bp);
            assert_eq!(after_thousand.last_updated_day, 1_010);
        }
    }

    #[test]
    fn over_harvest_depletes_and_dormant_wake_recovers() {
        let biome = BiomeKind::MeadowValley;
        let eq = RegionEcology::at_carrying_capacity(biome, 0);
        let mut depleted = eq;
        let heavy = HarvestPressure {
            flora_bp: 3_500,
            prey_bp: 3_500,
            predator_bp: 3_500,
        };
        depleted.advance_days(30, biome, heavy);
        assert!(depleted.flora_bp < eq.flora_bp / 2);
        assert!(depleted.prey_bp < eq.prey_bp / 2);
        assert!(depleted.predator_bp < eq.predator_bp / 2);
        assert!(depleted.within_bounds());

        // Waking after 1,000 undisturbed dormant days recovers to equilibrium
        // (within <= 15 bp integer fixed-point discretization tolerance).
        let mut recovered = depleted;
        recovered.advance_days(1_000, biome, HarvestPressure::default());
        assert!(recovered.flora_bp.abs_diff(eq.flora_bp) <= 15);
        assert!(recovered.prey_bp.abs_diff(eq.prey_bp) <= 15);
        assert!(recovered.predator_bp.abs_diff(eq.predator_bp) <= 15);
        assert!(recovered.soil_bp.abs_diff(eq.soil_bp) <= 15);
        assert_eq!(recovered.last_updated_day, 1_030);
    }

    #[test]
    fn u32_max_elapsed_days_never_overflows_and_stays_bounded() {
        for biome in BiomeKind::ALL {
            let mut eco = RegionEcology {
                flora_bp: 0,
                prey_bp: 0,
                predator_bp: 0,
                soil_bp: 0,
                last_updated_day: 5,
            };
            eco.advance_days(u32::MAX, biome, HarvestPressure::default());
            assert!(eco.within_bounds());
            assert_eq!(eco.last_updated_day, u32::MAX);

            let eq = RegionEcology::at_carrying_capacity(biome, u32::MAX);
            assert!(eco.flora_bp.abs_diff(eq.flora_bp) <= 15);
            assert!(eco.prey_bp.abs_diff(eq.prey_bp) <= 15);
            assert!(eco.predator_bp.abs_diff(eq.predator_bp) <= 15);
            assert!(eco.soil_bp.abs_diff(eq.soil_bp) <= 15);
        }
    }

    #[test]
    fn serde_round_trip_and_unknown_field_rejection() {
        let eco = RegionEcology::at_carrying_capacity(BiomeKind::RiversideStone, 42);
        let json = serde_json::to_string(&eco).unwrap();
        let decoded: RegionEcology = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, eco);
        assert_eq!(digest(&eco).unwrap(), digest(&decoded).unwrap());

        let bad = r#"{"flora_bp":1,"prey_bp":1,"predator_bp":1,"soil_bp":1,"last_updated_day":0,"extra":9}"#;
        assert!(serde_json::from_str::<RegionEcology>(bad).is_err());

        // Bioindicators & phenology pulse sanity.
        let indicators = eco.bioindicators(BiomeKind::RiversideStone);
        assert!(indicators.flora >= AbundanceTier::Healthy);
        assert_eq!(phenology_pulse_bp(0, BiomeKind::RiversideStone), -900);
        assert_eq!(phenology_pulse_bp(8, BiomeKind::RiversideStone), 900);
    }

    #[test]
    fn serde_rejects_out_of_range_stocks_including_65535() {
        let valid_max = r#"{"flora_bp":10000,"prey_bp":10000,"predator_bp":10000,"soil_bp":10000,"last_updated_day":7}"#;
        let decoded: RegionEcology = serde_json::from_str(valid_max).unwrap();
        assert!(decoded.within_bounds());

        let invalid_payloads = [
            r#"{"flora_bp":65535,"prey_bp":0,"predator_bp":0,"soil_bp":0,"last_updated_day":0}"#,
            r#"{"flora_bp":0,"prey_bp":65535,"predator_bp":0,"soil_bp":0,"last_updated_day":0}"#,
            r#"{"flora_bp":0,"prey_bp":0,"predator_bp":65535,"soil_bp":0,"last_updated_day":0}"#,
            r#"{"flora_bp":0,"prey_bp":0,"predator_bp":0,"soil_bp":65535,"last_updated_day":0}"#,
            r#"{"flora_bp":10001,"prey_bp":0,"predator_bp":0,"soil_bp":0,"last_updated_day":0}"#,
            r#"{"flora_bp":0,"prey_bp":10001,"predator_bp":0,"soil_bp":0,"last_updated_day":0}"#,
            r#"{"flora_bp":0,"prey_bp":0,"predator_bp":10001,"soil_bp":0,"last_updated_day":0}"#,
            r#"{"flora_bp":0,"prey_bp":0,"predator_bp":0,"soil_bp":10001,"last_updated_day":0}"#,
        ];
        for payload in invalid_payloads {
            assert!(
                serde_json::from_str::<RegionEcology>(payload).is_err(),
                "out-of-range ecology payload must be rejected: {payload}"
            );
        }
    }

    #[test]
    fn dormant_catchup_matches_daily_steps_on_discrete_fixed_point_counterexample() {
        let biome = BiomeKind::MeadowValley;
        let start = RegionEcology {
            flora_bp: 0,
            prey_bp: 0,
            predator_bp: 1,
            soil_bp: 8_200,
            last_updated_day: 0,
        };
        let harvest = HarvestPressure {
            flora_bp: 10_000,
            prey_bp: 10_000,
            predator_bp: 0,
        };

        let mut single_wake = start;
        single_wake.advance_days(4_096, biome, harvest);

        let mut daily = start;
        for _ in 0..4_096 {
            daily.advance_days(1, biome, harvest);
        }

        let mut chunked_a = start;
        for dt in [1_u32, 63, 64, 128, 3_840] {
            chunked_a.advance_days(dt, biome, harvest);
        }

        let mut chunked_b = start;
        for dt in [50_u32, 4_046] {
            chunked_b.advance_days(dt, biome, harvest);
        }

        assert_eq!(daily.predator_bp, 1);
        assert_eq!(single_wake, daily);
        assert_eq!(chunked_a, daily);
        assert_eq!(chunked_b, daily);
    }

    proptest! {
        #[test]
        fn arbitrary_states_and_elapsed_days_stay_within_conservation_bounds(
            flora in 0u16..=CAPACITY_BP,
            prey in 0u16..=CAPACITY_BP,
            predator in 0u16..=CAPACITY_BP,
            soil in 0u16..=CAPACITY_BP,
            start_day in any::<u32>(),
            elapsed in prop_oneof![0u32..=128, 129u32..=10_000, Just(u32::MAX)],
            biome in biome_strategy(),
            h_flora in 0u16..=CAPACITY_BP,
            h_prey in 0u16..=CAPACITY_BP,
            h_pred in 0u16..=CAPACITY_BP,
        ) {
            let mut a = RegionEcology {
                flora_bp: flora,
                prey_bp: prey,
                predator_bp: predator,
                soil_bp: soil,
                last_updated_day: start_day,
            };
            let mut b = a;
            let harvest = HarvestPressure {
                flora_bp: h_flora,
                prey_bp: h_prey,
                predator_bp: h_pred,
            };
            a.advance_days(elapsed, biome, harvest);
            b.advance_days(elapsed, biome, harvest);
            prop_assert_eq!(a, b);
            prop_assert!(a.within_bounds());
            prop_assert_eq!(a.last_updated_day, start_day.saturating_add(elapsed));
        }

        #[test]
        fn zero_harvest_dormant_wake_converges_near_carrying_capacity(
            flora in 0u16..=CAPACITY_BP,
            prey in 0u16..=CAPACITY_BP,
            predator in 0u16..=CAPACITY_BP,
            soil in 0u16..=CAPACITY_BP,
            biome in biome_strategy(),
        ) {
            let eq = RegionEcology::at_carrying_capacity(biome, 0);
            let mut eco = RegionEcology {
                flora_bp: flora,
                prey_bp: prey,
                predator_bp: predator,
                soil_bp: soil,
                last_updated_day: 0,
            };
            eco.advance_days(1_000, biome, HarvestPressure::default());
            prop_assert!(eco.within_bounds());
            // Discrete integer rounding creates a narrow (~20 bp) fixed-point
            // deadband around carrying capacity depending on approach direction.
            prop_assert!(eco.flora_bp.abs_diff(eq.flora_bp) <= 25);
            prop_assert!(eco.prey_bp.abs_diff(eq.prey_bp) <= 25);
            prop_assert!(eco.predator_bp.abs_diff(eq.predator_bp) <= 25);
            prop_assert!(eco.soil_bp.abs_diff(eq.soil_bp) <= 25);
        }

        #[test]
        fn partition_equivalence_and_daily_stepping_match_exactly(
            flora in 0u16..=CAPACITY_BP,
            prey in 0u16..=CAPACITY_BP,
            predator in 0u16..=CAPACITY_BP,
            soil in 0u16..=CAPACITY_BP,
            d1 in 0u32..=256,
            d2 in 0u32..=256,
            long_extra in prop_oneof![0u32..=512, 513u32..=50_000],
            biome in biome_strategy(),
            h_flora in 0u16..=CAPACITY_BP,
            h_prey in 0u16..=CAPACITY_BP,
            h_pred in 0u16..=CAPACITY_BP,
        ) {
            let start = RegionEcology {
                flora_bp: flora,
                prey_bp: prey,
                predator_bp: predator,
                soil_bp: soil,
                last_updated_day: 0,
            };
            let harvest = HarvestPressure {
                flora_bp: h_flora,
                prey_bp: h_prey,
                predator_bp: h_pred,
            };

            let short_total = d1 + d2;
            let mut single_short = start;
            single_short.advance_days(short_total, biome, harvest);

            let mut daily = start;
            for _ in 0..short_total {
                daily.advance_days(1, biome, harvest);
            }
            prop_assert_eq!(single_short, daily);

            let mut split_long = start;
            split_long.advance_days(d1, biome, harvest);
            split_long.advance_days(d2, biome, harvest);
            split_long.advance_days(long_extra, biome, harvest);

            let mut single_long = start;
            single_long.advance_days(short_total + long_extra, biome, harvest);
            prop_assert_eq!(split_long, single_long);
        }
    }
}
