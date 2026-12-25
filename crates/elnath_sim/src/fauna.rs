//! Zero-guilt 16-byte secure-base companion bonds and 30-second weather-lookahead
//! diegetic bioindicators.
//!
//! Each [`CompanionBond`] fits in an exact `#[repr(C)]`, `Copy`, 16-byte layout
//! (`align_of <= 4`) with pure-integer basis-point trust (`0..=10_000`),
//! strictly monotonic secure-base [`BondTier`] progression, daily interaction
//! caps preventing spam grinding, and zero starvation or neglect decay across
//! arbitrarily long dormant `fast_forward` intervals.

use crate::{TICKS_PER_SECOND, TimeOfDay, WEATHER_PERIOD_SECONDS, Weather, WorldClock};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Basis-point ceiling for companion trust (`10_000 bp = 100.00%`).
pub const MAX_TRUST_BP: u16 = 10_000;

/// Trust threshold separating [`BondTier::Shy`] from [`BondTier::Curious`].
pub const CURIOUS_THRESHOLD_BP: u16 = 2_500;

/// Trust threshold separating [`BondTier::Curious`] from [`BondTier::Familiar`].
pub const FAMILIAR_THRESHOLD_BP: u16 = 5_500;

/// Trust threshold separating [`BondTier::Familiar`] from [`BondTier::Bonded`].
pub const BONDED_THRESHOLD_BP: u16 = 8_500;

/// Maximum trust gain allowed per simulation day (`bp/day`), preventing spam
/// grinding while keeping cozy zero-guilt progression.
pub const DAILY_TRUST_CAP_BP: u16 = 600;

/// Maximum trust-granting interactions counted per simulation day.
pub const MAX_DAILY_INTERACTIONS: u8 = 4;

/// Minimum dormant day gap before the companion offers a warm reunion greeting.
pub const REUNION_GAP_DAYS: u32 = 2;

/// Lookahead horizon in simulation seconds for diegetic fauna weather cues (`30 s`).
pub const BIOINDICATOR_LOOKAHEAD_SECONDS: u64 = WEATHER_PERIOD_SECONDS;

/// Bitmask ceiling for discovered favorite interaction flags (4 interaction kinds).
pub const FAVORITE_FLAGS_MASK: u8 = 0x0F;

/// Deterministic companion fauna species.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CompanionSpecies {
    TownCat = 0,
    RiverOtter = 1,
    Swallow = 2,
    Shiba = 3,
}

impl CompanionSpecies {
    /// All companion species in canonical discriminant order.
    pub const ALL: [Self; 4] = [Self::TownCat, Self::RiverOtter, Self::Swallow, Self::Shiba];

    /// Favorite interaction kind for this species.
    pub const fn favorite_interaction(self) -> CompanionInteraction {
        match self {
            Self::TownCat => CompanionInteraction::QuietPresence,
            Self::RiverOtter => CompanionInteraction::PlayTogether,
            Self::Swallow => CompanionInteraction::ShareTreat,
            Self::Shiba => CompanionInteraction::GentleGreet,
        }
    }
}

/// Pure SplitMix64 mixer for deterministic species selection.
const fn splitmix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Deterministically assigns a [`CompanionSpecies`] from `(world_seed, companion_id)`.
pub const fn deterministic_species(world_seed: u64, companion_id: u32) -> CompanionSpecies {
    let mixed = splitmix64(world_seed ^ (companion_id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    CompanionSpecies::ALL[(mixed % 4) as usize]
}

/// Monotonic secure-base bond tier.
///
/// Once reached, a [`BondTier`] never regresses across dormancy or missed days.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum BondTier {
    Shy = 0,
    Curious = 1,
    Familiar = 2,
    Bonded = 3,
}

impl BondTier {
    /// All tiers in ascending monotonic order.
    pub const ALL: [Self; 4] = [Self::Shy, Self::Curious, Self::Familiar, Self::Bonded];

    /// Maps bounded trust basis points (`0..=MAX_TRUST_BP`) monotonically to a [`BondTier`].
    pub const fn from_trust_bp(trust_bp: u16) -> Self {
        if trust_bp >= BONDED_THRESHOLD_BP {
            Self::Bonded
        } else if trust_bp >= FAMILIAR_THRESHOLD_BP {
            Self::Familiar
        } else if trust_bp >= CURIOUS_THRESHOLD_BP {
            Self::Curious
        } else {
            Self::Shy
        }
    }
}

/// Cozy player-companion interaction kinds.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CompanionInteraction {
    QuietPresence = 0,
    GentleGreet = 1,
    ShareTreat = 2,
    PlayTogether = 3,
}

impl CompanionInteraction {
    /// All interaction kinds in canonical order.
    pub const ALL: [Self; 4] = [
        Self::QuietPresence,
        Self::GentleGreet,
        Self::ShareTreat,
        Self::PlayTogether,
    ];

    /// Single-bit mask in `favorite_flags` for this interaction kind.
    pub const fn bit(self) -> u8 {
        1u8 << (self as u8)
    }

    /// Base trust gain in basis points for this interaction with `species`.
    pub const fn trust_gain_bp(self, species: CompanionSpecies) -> u16 {
        let base = match self {
            Self::QuietPresence => 140,
            Self::GentleGreet => 160,
            Self::ShareTreat => 200,
            Self::PlayTogether => 180,
        };
        if self as u8 == species.favorite_interaction() as u8 {
            base + 60
        } else {
            base
        }
    }
}

/// Zero-allocation result returned by [`CompanionBond::interact`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InteractionOutcome {
    pub trust_gained_bp: u16,
    pub trust_bp: u16,
    pub tier: BondTier,
    pub tier_advanced: bool,
    pub daily_cap_reached: bool,
    pub reunion_greeting: bool,
    pub favorite_matched: bool,
}

/// Validation errors returned when constructing or deserializing a [`CompanionBond`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FaunaError {
    TrustOutOfRange {
        value: u16,
    },
    DailyTrustOutOfRange {
        value: u16,
        max: u16,
    },
    DailyInteractionsOutOfRange {
        value: u8,
        max: u8,
    },
    TierMismatch {
        tier: BondTier,
        expected: BondTier,
        trust_bp: u16,
    },
    FavoriteFlagsInvalid {
        flags: u8,
    },
    DailyTrustWithoutInteractions {
        daily_trust_gained_bp: u16,
    },
    DailyTrustExceedsTotal {
        daily_trust_gained_bp: u16,
        trust_bp: u16,
    },
}

impl fmt::Display for FaunaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::TrustOutOfRange { value } => {
                write!(f, "companion `trust_bp` ({value}) exceeds {MAX_TRUST_BP}")
            }
            Self::DailyTrustOutOfRange { value, max } => {
                write!(
                    f,
                    "companion `daily_trust_gained_bp` ({value}) exceeds {max}"
                )
            }
            Self::DailyInteractionsOutOfRange { value, max } => {
                write!(f, "companion `daily_interactions` ({value}) exceeds {max}")
            }
            Self::TierMismatch {
                tier,
                expected,
                trust_bp,
            } => {
                write!(
                    f,
                    "companion `tier` ({tier:?}) does not match expected {expected:?} for trust_bp={trust_bp}"
                )
            }
            Self::FavoriteFlagsInvalid { flags } => {
                write!(
                    f,
                    "companion `favorite_flags` (0x{flags:02x}) contains bits outside 0x{FAVORITE_FLAGS_MASK:02x}"
                )
            }
            Self::DailyTrustWithoutInteractions {
                daily_trust_gained_bp,
            } => {
                write!(
                    f,
                    "companion `daily_trust_gained_bp` ({daily_trust_gained_bp}) cannot be non-zero with 0 daily interactions"
                )
            }
            Self::DailyTrustExceedsTotal {
                daily_trust_gained_bp,
                trust_bp,
            } => {
                write!(
                    f,
                    "companion `daily_trust_gained_bp` ({daily_trust_gained_bp}) exceeds total `trust_bp` ({trust_bp})"
                )
            }
        }
    }
}

impl std::error::Error for FaunaError {}

const fn pack_species_tier(species: CompanionSpecies, tier: BondTier) -> u8 {
    (species as u8) | ((tier as u8) << 4)
}

const fn unpack_species(packed: u8) -> CompanionSpecies {
    match packed & 0x0F {
        0 => CompanionSpecies::TownCat,
        1 => CompanionSpecies::RiverOtter,
        2 => CompanionSpecies::Swallow,
        _ => CompanionSpecies::Shiba,
    }
}

const fn unpack_tier(packed: u8) -> BondTier {
    match packed >> 4 {
        0 => BondTier::Shy,
        1 => BondTier::Curious,
        2 => BondTier::Familiar,
        _ => BondTier::Bonded,
    }
}

/// Unchecked wire mirror used by `#[serde(try_from = "RawCompanionBond", into = "RawCompanionBond")]`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCompanionBond {
    companion_id: u32,
    last_interaction_day: u32,
    trust_bp: u16,
    daily_trust_gained_bp: u16,
    species: CompanionSpecies,
    tier: BondTier,
    daily_interactions: u8,
    favorite_flags: u8,
    reunion_ready: bool,
}

/// Compact 16-byte `#[repr(C)]`, `Copy` zero-guilt secure-base companion bond.
///
/// Exact layout (0 bytes padding, `size_of == 16`, `align_of == 4`):
/// - `0..4`: `companion_id: u32`
/// - `4..8`: `last_interaction_day: u32`
/// - `8..10`: `trust_bp: u16` (`0..=10_000`)
/// - `10..12`: `daily_trust_gained_bp: u16` (`0..=DAILY_TRUST_CAP_BP`)
/// - `12`: `species_and_tier: u8` (low nibble [`CompanionSpecies`], high nibble [`BondTier`])
/// - `13`: `daily_interactions: u8` (`0..=MAX_DAILY_INTERACTIONS`)
/// - `14`: `favorite_flags: u8` (low 4 bits mark discovered favorite interactions)
/// - `15`: `reunion_ready: u8` (`0` or `1`; warm welcome flag after dormancy)
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawCompanionBond", into = "RawCompanionBond")]
pub struct CompanionBond {
    companion_id: u32,
    last_interaction_day: u32,
    trust_bp: u16,
    daily_trust_gained_bp: u16,
    species_and_tier: u8,
    daily_interactions: u8,
    favorite_flags: u8,
    reunion_ready: u8,
}

const _: () = assert!(std::mem::size_of::<CompanionBond>() == 16);
const _: () = assert!(std::mem::align_of::<CompanionBond>() <= 4);

impl From<CompanionBond> for RawCompanionBond {
    fn from(bond: CompanionBond) -> Self {
        Self {
            companion_id: bond.companion_id,
            last_interaction_day: bond.last_interaction_day,
            trust_bp: bond.trust_bp,
            daily_trust_gained_bp: bond.daily_trust_gained_bp,
            species: bond.species(),
            tier: bond.tier(),
            daily_interactions: bond.daily_interactions,
            favorite_flags: bond.favorite_flags,
            reunion_ready: bond.reunion_ready != 0,
        }
    }
}

impl TryFrom<RawCompanionBond> for CompanionBond {
    type Error = FaunaError;

    fn try_from(raw: RawCompanionBond) -> Result<Self, Self::Error> {
        Self::from_parts(
            raw.companion_id,
            raw.last_interaction_day,
            raw.trust_bp,
            raw.daily_trust_gained_bp,
            raw.species,
            raw.tier,
            raw.daily_interactions,
            raw.favorite_flags,
            raw.reunion_ready,
        )
    }
}

impl CompanionBond {
    /// Creates a new shy companion bond on `start_day` with zero guilt and zero decay.
    pub const fn new(companion_id: u32, species: CompanionSpecies, start_day: u32) -> Self {
        Self {
            companion_id,
            last_interaction_day: start_day,
            trust_bp: 0,
            daily_trust_gained_bp: 0,
            species_and_tier: pack_species_tier(species, BondTier::Shy),
            daily_interactions: 0,
            favorite_flags: 0,
            reunion_ready: 0,
        }
    }

    /// Creates a new companion bond with species deterministically derived from
    /// `(world_seed, companion_id)`.
    pub const fn seeded(world_seed: u64, companion_id: u32, start_day: u32) -> Self {
        Self::new(
            companion_id,
            deterministic_species(world_seed, companion_id),
            start_day,
        )
    }

    /// Checked constructor enforcing all basis-point, cap, flag, and tier invariants.
    #[allow(clippy::too_many_arguments)]
    pub const fn from_parts(
        companion_id: u32,
        last_interaction_day: u32,
        trust_bp: u16,
        daily_trust_gained_bp: u16,
        species: CompanionSpecies,
        tier: BondTier,
        daily_interactions: u8,
        favorite_flags: u8,
        reunion_ready: bool,
    ) -> Result<Self, FaunaError> {
        if trust_bp > MAX_TRUST_BP {
            return Err(FaunaError::TrustOutOfRange { value: trust_bp });
        }
        if daily_trust_gained_bp > DAILY_TRUST_CAP_BP {
            return Err(FaunaError::DailyTrustOutOfRange {
                value: daily_trust_gained_bp,
                max: DAILY_TRUST_CAP_BP,
            });
        }
        if daily_interactions > MAX_DAILY_INTERACTIONS {
            return Err(FaunaError::DailyInteractionsOutOfRange {
                value: daily_interactions,
                max: MAX_DAILY_INTERACTIONS,
            });
        }
        if daily_interactions == 0 && daily_trust_gained_bp > 0 {
            return Err(FaunaError::DailyTrustWithoutInteractions {
                daily_trust_gained_bp,
            });
        }
        if daily_trust_gained_bp > trust_bp {
            return Err(FaunaError::DailyTrustExceedsTotal {
                daily_trust_gained_bp,
                trust_bp,
            });
        }
        let expected = BondTier::from_trust_bp(trust_bp);
        if tier as u8 != expected as u8 {
            return Err(FaunaError::TierMismatch {
                tier,
                expected,
                trust_bp,
            });
        }
        if (favorite_flags & !FAVORITE_FLAGS_MASK) != 0 {
            return Err(FaunaError::FavoriteFlagsInvalid {
                flags: favorite_flags,
            });
        }
        Ok(Self {
            companion_id,
            last_interaction_day,
            trust_bp,
            daily_trust_gained_bp,
            species_and_tier: pack_species_tier(species, tier),
            daily_interactions,
            favorite_flags,
            reunion_ready: if reunion_ready { 1 } else { 0 },
        })
    }

    pub const fn companion_id(&self) -> u32 {
        self.companion_id
    }

    pub const fn last_interaction_day(&self) -> u32 {
        self.last_interaction_day
    }

    pub const fn trust_bp(&self) -> u16 {
        self.trust_bp
    }

    pub const fn daily_trust_gained_bp(&self) -> u16 {
        self.daily_trust_gained_bp
    }

    pub const fn species(&self) -> CompanionSpecies {
        unpack_species(self.species_and_tier)
    }

    pub const fn tier(&self) -> BondTier {
        unpack_tier(self.species_and_tier)
    }

    pub const fn daily_interactions(&self) -> u8 {
        self.daily_interactions
    }

    pub const fn favorite_flags(&self) -> u8 {
        self.favorite_flags
    }

    pub const fn reunion_ready(&self) -> bool {
        self.reunion_ready != 0
    }

    /// Remaining daily trust allowance in basis points on `current_day`.
    ///
    /// Returns `0` when [`Self::interact`] would grant nothing: `current_day` is
    /// earlier than the last recorded day, or the day's interactions are used
    /// up. The lifetime [`MAX_TRUST_BP`] ceiling is not reflected here.
    pub const fn remaining_daily_trust_bp(&self, current_day: u32) -> u16 {
        if current_day > self.last_interaction_day {
            DAILY_TRUST_CAP_BP
        } else if current_day < self.last_interaction_day
            || self.daily_interactions >= MAX_DAILY_INTERACTIONS
        {
            0
        } else {
            DAILY_TRUST_CAP_BP.saturating_sub(self.daily_trust_gained_bp)
        }
    }

    /// Advances the companion across `elapsed_days` dormant days in `O(1)`.
    ///
    /// Strict zero-guilt / secure-base invariants:
    /// - Zero starvation, zero neglect decay: `trust_bp` and `tier()` NEVER decrease.
    /// - `fast_forward`-invariant and partition-equivalent:
    ///   `fast_forward(a); fast_forward(b) == fast_forward(a.saturating_add(b))`.
    /// - Resets the daily interaction allowance for the new day and queues a
    ///   warm reunion greeting instead of any penalty.
    /// - Does nothing unless the stored day advances, so calls saturated at
    ///   `u32::MAX` cannot refill the daily allowance.
    pub fn fast_forward(&mut self, elapsed_days: u32) {
        let new_day = self.last_interaction_day.saturating_add(elapsed_days);
        if new_day <= self.last_interaction_day {
            return;
        }
        self.last_interaction_day = new_day;
        self.daily_interactions = 0;
        self.daily_trust_gained_bp = 0;
        self.reunion_ready = 1;
    }

    /// Records a cozy interaction on `current_day`, enforcing the daily trust
    /// and interaction caps without ever penalizing the player or reducing trust.
    pub fn interact(&mut self, kind: CompanionInteraction, current_day: u32) -> InteractionOutcome {
        let species = self.species();
        let old_tier = self.tier();

        // Guard against out-of-order past timestamps without panicking or decaying trust.
        if current_day < self.last_interaction_day {
            return InteractionOutcome {
                trust_gained_bp: 0,
                trust_bp: self.trust_bp,
                tier: old_tier,
                tier_advanced: false,
                daily_cap_reached: true,
                reunion_greeting: false,
                favorite_matched: false,
            };
        }

        let mut reunion_greeting = self.reunion_ready != 0;
        if current_day > self.last_interaction_day {
            if current_day - self.last_interaction_day >= REUNION_GAP_DAYS {
                reunion_greeting = true;
            }
            self.last_interaction_day = current_day;
            self.daily_interactions = 0;
            self.daily_trust_gained_bp = 0;
        }
        self.reunion_ready = 0;

        let favorite_matched = kind as u8 == species.favorite_interaction() as u8;
        if favorite_matched {
            self.favorite_flags |= kind.bit();
        }

        if self.daily_interactions >= MAX_DAILY_INTERACTIONS
            || self.daily_trust_gained_bp >= DAILY_TRUST_CAP_BP
        {
            return InteractionOutcome {
                trust_gained_bp: 0,
                trust_bp: self.trust_bp,
                tier: old_tier,
                tier_advanced: false,
                daily_cap_reached: true,
                reunion_greeting,
                favorite_matched,
            };
        }

        let raw_gain = kind.trust_gain_bp(species);
        let allowed_daily = DAILY_TRUST_CAP_BP.saturating_sub(self.daily_trust_gained_bp);
        let allowed_total = MAX_TRUST_BP.saturating_sub(self.trust_bp);
        let gain = raw_gain.min(allowed_daily).min(allowed_total);

        self.trust_bp = self.trust_bp.saturating_add(gain);
        self.daily_trust_gained_bp = self.daily_trust_gained_bp.saturating_add(gain);
        self.daily_interactions = self.daily_interactions.saturating_add(1);

        let new_tier = BondTier::from_trust_bp(self.trust_bp);
        self.species_and_tier = pack_species_tier(species, new_tier);

        InteractionOutcome {
            trust_gained_bp: gain,
            trust_bp: self.trust_bp,
            tier: new_tier,
            tier_advanced: new_tier > old_tier,
            daily_cap_reached: self.daily_interactions >= MAX_DAILY_INTERACTIONS
                || self.daily_trust_gained_bp >= DAILY_TRUST_CAP_BP,
            reunion_greeting,
            favorite_matched,
        }
    }
}

/// Zero-UI diegetic ambient fauna weather cue derived from current conditions
/// and the deterministic 30-second weather lookahead.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum BioindicatorCue {
    /// Town cats tuck under wooden eaves ahead of or during storms and steady rain.
    ShelteredCat = 0,
    /// Swallows skim low above streets and rivers as barometric pressure drops before rain.
    LowSwallows = 1,
    /// Fireflies drift above calm water and hedges at dusk in gentle weather.
    DuskFireflies = 2,
    /// River otters surface playfully as rain eases into clearer weather.
    ClearingOtters = 3,
    /// Swallows glide high on crisp daytime breezes.
    HighSwallows = 4,
    /// Town cats and shibas stretch in warm sunbeams during calm clear daylight.
    SunnyStretch = 5,
    /// Quiet sheltered perches during calm night hours.
    QuietPerch = 6,
}

impl BioindicatorCue {
    /// Every diegetic bioindicator cue in canonical discriminant order.
    pub const ALL: [Self; 7] = [
        Self::ShelteredCat,
        Self::LowSwallows,
        Self::DuskFireflies,
        Self::ClearingOtters,
        Self::HighSwallows,
        Self::SunnyStretch,
        Self::QuietPerch,
    ];
}

/// Pure, zero-allocation deterministic diegetic bioindicator helper mapping
/// `(current_weather, upcoming_weather, time_of_day)` (with 30-second weather
/// lookahead) to a world-readable [`BioindicatorCue`].
pub const fn bioindicator_cue(
    current_weather: Weather,
    upcoming_weather: Weather,
    time_of_day: TimeOfDay,
) -> BioindicatorCue {
    // 1. Storm active or approaching within 30 s: fauna tuck under eaves immediately.
    if matches!(current_weather, Weather::Storm) || matches!(upcoming_weather, Weather::Storm) {
        return BioindicatorCue::ShelteredCat;
    }

    // 2. Rain approaching from calmer weather within 30 s: barometric low swallows.
    if !matches!(current_weather, Weather::Rain) && matches!(upcoming_weather, Weather::Rain) {
        return BioindicatorCue::LowSwallows;
    }

    // 3. Currently raining: otters emerge if clearing within 30 s, else cats stay sheltered.
    if matches!(current_weather, Weather::Rain) {
        return if matches!(upcoming_weather, Weather::Clear | Weather::Breeze) {
            BioindicatorCue::ClearingOtters
        } else {
            BioindicatorCue::ShelteredCat
        };
    }

    // 4. Calm / breezy weather remaining calm over the next 30 s.
    match time_of_day {
        TimeOfDay::Dusk => BioindicatorCue::DuskFireflies,
        TimeOfDay::Night => BioindicatorCue::QuietPerch,
        TimeOfDay::Dawn | TimeOfDay::Morning | TimeOfDay::Midday => match current_weather {
            Weather::Clear => BioindicatorCue::SunnyStretch,
            Weather::Breeze => BioindicatorCue::HighSwallows,
            Weather::Rain | Weather::Storm => BioindicatorCue::ShelteredCat,
        },
    }
}

/// Evaluates [`bioindicator_cue`] directly from the authoritative [`WorldClock`]
/// at `(seed, tick)` using the exact 30-second (`WEATHER_PERIOD_SECONDS`)
/// deterministic weather lookahead, with zero heap allocations.
pub fn bioindicator_cue_at(seed: u64, tick: u64) -> BioindicatorCue {
    let now = WorldClock::at(seed, tick);
    let lookahead_ticks =
        BIOINDICATOR_LOOKAHEAD_SECONDS.saturating_mul(u64::from(TICKS_PER_SECOND));
    let upcoming = WorldClock::at(seed, tick.saturating_add(lookahead_ticks));
    bioindicator_cue(now.weather, upcoming.weather, now.time)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DAY_TICKS, digest, heap};
    use proptest::prelude::*;

    fn species_strategy() -> impl Strategy<Value = CompanionSpecies> {
        prop_oneof![
            Just(CompanionSpecies::TownCat),
            Just(CompanionSpecies::RiverOtter),
            Just(CompanionSpecies::Swallow),
            Just(CompanionSpecies::Shiba),
        ]
    }

    fn interaction_strategy() -> impl Strategy<Value = CompanionInteraction> {
        prop_oneof![
            Just(CompanionInteraction::QuietPresence),
            Just(CompanionInteraction::GentleGreet),
            Just(CompanionInteraction::ShareTreat),
            Just(CompanionInteraction::PlayTogether),
        ]
    }

    fn weather_strategy() -> impl Strategy<Value = Weather> {
        prop_oneof![
            Just(Weather::Clear),
            Just(Weather::Breeze),
            Just(Weather::Rain),
            Just(Weather::Storm),
        ]
    }

    fn time_strategy() -> impl Strategy<Value = TimeOfDay> {
        prop_oneof![
            Just(TimeOfDay::Dawn),
            Just(TimeOfDay::Morning),
            Just(TimeOfDay::Midday),
            Just(TimeOfDay::Dusk),
            Just(TimeOfDay::Night),
        ]
    }

    #[test]
    fn companion_bond_is_exact_16_bytes_and_align_le_4() {
        assert_eq!(std::mem::size_of::<CompanionBond>(), 16);
        assert!(std::mem::align_of::<CompanionBond>() <= 4);
        assert_eq!(std::mem::align_of::<CompanionBond>(), 4);
    }

    #[test]
    fn zero_guilt_fast_forward_10000_dormant_days_never_reduces_trust_or_tier() {
        for species in CompanionSpecies::ALL {
            let mut bond = CompanionBond::new(42, species, 1);
            // Build trust across 20 days to reach Bonded tier.
            for day in 1u32..=20 {
                for kind in CompanionInteraction::ALL {
                    bond.interact(kind, day);
                }
            }
            assert_eq!(bond.tier(), BondTier::Bonded);
            let before_trust = bond.trust_bp();
            let before_tier = bond.tier();
            assert!(before_trust >= BONDED_THRESHOLD_BP);

            // Fast-forward 10,000 dormant days: zero starvation, zero neglect decay!
            bond.fast_forward(10_000);
            assert_eq!(bond.trust_bp(), before_trust);
            assert_eq!(bond.tier(), before_tier);
            assert_eq!(bond.last_interaction_day(), 10_020);
            assert_eq!(bond.daily_interactions(), 0);
            assert_eq!(bond.daily_trust_gained_bp(), 0);
            assert!(bond.reunion_ready());

            // Returning player receives a warm reunion greeting, zero penalty.
            let reunion = bond.interact(species.favorite_interaction(), 10_020);
            assert!(reunion.reunion_greeting);
            assert!(bond.trust_bp() >= before_trust);
            assert_eq!(bond.tier(), before_tier);

            // Extreme u32::MAX fast_forward saturates day cleanly with zero trust/tier loss.
            let trust_before_max = bond.trust_bp();
            bond.fast_forward(u32::MAX);
            assert_eq!(bond.trust_bp(), trust_before_max);
            assert_eq!(bond.tier(), before_tier);
            assert_eq!(bond.last_interaction_day(), u32::MAX);
        }
    }

    #[test]
    fn daily_cap_prevents_spam_grinding_while_staying_zero_guilt() {
        let mut bond = CompanionBond::new(7, CompanionSpecies::TownCat, 10);
        let mut day_total = 0u16;
        for i in 0..20 {
            let out = bond.interact(CompanionInteraction::ShareTreat, 10);
            day_total = day_total.saturating_add(out.trust_gained_bp);
            assert!(bond.daily_trust_gained_bp() <= DAILY_TRUST_CAP_BP);
            assert!(bond.daily_interactions() <= MAX_DAILY_INTERACTIONS);
            if i >= 3 {
                assert!(out.daily_cap_reached);
            }
        }
        assert_eq!(day_total, DAILY_TRUST_CAP_BP);
        assert_eq!(bond.trust_bp(), DAILY_TRUST_CAP_BP);

        // Next day resets daily cap cleanly.
        assert_eq!(bond.remaining_daily_trust_bp(10), 0);
        assert_eq!(bond.remaining_daily_trust_bp(11), DAILY_TRUST_CAP_BP);
        let next_day = bond.interact(CompanionInteraction::QuietPresence, 11);
        assert!(next_day.trust_gained_bp > 0);
        assert!(next_day.favorite_matched);
        assert_eq!(
            bond.favorite_flags() & CompanionInteraction::QuietPresence.bit(),
            CompanionInteraction::QuietPresence.bit()
        );
    }

    #[test]
    fn saturated_fast_forward_at_u32_max_cannot_bypass_the_daily_cap() {
        let mut bond = CompanionBond::new(7, CompanionSpecies::TownCat, u32::MAX - 1);
        bond.interact(CompanionInteraction::ShareTreat, u32::MAX - 1);
        let trust_before = bond.trust_bp();

        // The last real advance still resets the allowance.
        bond.fast_forward(1);
        assert_eq!(bond.last_interaction_day(), u32::MAX);
        assert_eq!(bond.daily_interactions(), 0);
        assert_eq!(bond.remaining_daily_trust_bp(u32::MAX), DAILY_TRUST_CAP_BP);

        for elapsed_days in [1, 1, 2, u32::MAX, 0, 1] {
            for _ in 0..MAX_DAILY_INTERACTIONS {
                bond.interact(CompanionInteraction::ShareTreat, u32::MAX);
            }
            let capped = bond;
            bond.fast_forward(elapsed_days);
            assert_eq!(bond, capped);
        }
        assert_eq!(bond.trust_bp(), trust_before + DAILY_TRUST_CAP_BP);
        assert_eq!(bond.remaining_daily_trust_bp(u32::MAX), 0);
    }

    #[test]
    fn remaining_daily_trust_is_zero_whenever_interact_would_grant_nothing() {
        // Rolled-back day: interact rejects it, so nothing is available.
        let mut bond = CompanionBond::new(7, CompanionSpecies::Shiba, 10);
        assert_eq!(bond.remaining_daily_trust_bp(10), DAILY_TRUST_CAP_BP);
        for day in [0, 9] {
            assert_eq!(bond.remaining_daily_trust_bp(day), 0);
            let before = bond;
            let out = bond.interact(CompanionInteraction::QuietPresence, day);
            assert_eq!(out.trust_gained_bp, 0);
            assert_eq!(bond, before);
        }

        // Four 140 bp interactions use up the count while 40 bp of cap is unspent.
        for used in 1..=MAX_DAILY_INTERACTIONS {
            bond.interact(CompanionInteraction::QuietPresence, 10);
            let expected = if used < MAX_DAILY_INTERACTIONS {
                DAILY_TRUST_CAP_BP - 140 * u16::from(used)
            } else {
                0
            };
            assert_eq!(bond.remaining_daily_trust_bp(10), expected);
        }
        assert_eq!(bond.daily_trust_gained_bp(), 560);
        let out = bond.interact(CompanionInteraction::QuietPresence, 10);
        assert_eq!(out.trust_gained_bp, 0);
        assert_eq!(bond.remaining_daily_trust_bp(9), 0);
        assert_eq!(bond.remaining_daily_trust_bp(11), DAILY_TRUST_CAP_BP);
    }

    #[test]
    fn deterministic_species_covers_all_four_species() {
        let mut seen = [false; 4];
        for id in 0u32..64 {
            let s1 = deterministic_species(99, id);
            let s2 = deterministic_species(99, id);
            assert_eq!(s1, s2);
            seen[s1 as usize] = true;
        }
        assert_eq!(seen, [true; 4]);
    }

    #[test]
    fn checked_serde_roundtrip_and_corrupt_payload_rejection() {
        let mut bond = CompanionBond::seeded(42, 11, 5);
        bond.interact(CompanionInteraction::ShareTreat, 5);
        let json = serde_json::to_string(&bond).unwrap();
        let decoded: CompanionBond = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, bond);
        assert_eq!(digest(&bond).unwrap(), digest(&decoded).unwrap());

        // Unknown field rejected.
        let with_extra = json.replacen('}', r#","extra":7}"#, 1);
        assert!(serde_json::from_str::<CompanionBond>(&with_extra).is_err());

        // Out-of-range trust, daily cap, mismatched tier, bad flags, and zero-interaction trust.
        let invalid_payloads = [
            r#"{"companion_id":1,"last_interaction_day":0,"trust_bp":10001,"daily_trust_gained_bp":0,"species":"TownCat","tier":"Bonded","daily_interactions":0,"favorite_flags":0,"reunion_ready":false}"#,
            r#"{"companion_id":1,"last_interaction_day":0,"trust_bp":601,"daily_trust_gained_bp":601,"species":"TownCat","tier":"Shy","daily_interactions":1,"favorite_flags":0,"reunion_ready":false}"#,
            r#"{"companion_id":1,"last_interaction_day":0,"trust_bp":100,"daily_trust_gained_bp":100,"species":"TownCat","tier":"Shy","daily_interactions":5,"favorite_flags":0,"reunion_ready":false}"#,
            r#"{"companion_id":1,"last_interaction_day":0,"trust_bp":100,"daily_trust_gained_bp":100,"species":"TownCat","tier":"Bonded","daily_interactions":1,"favorite_flags":0,"reunion_ready":false}"#,
            r#"{"companion_id":1,"last_interaction_day":0,"trust_bp":9000,"daily_trust_gained_bp":0,"species":"TownCat","tier":"Shy","daily_interactions":0,"favorite_flags":0,"reunion_ready":false}"#,
            r#"{"companion_id":1,"last_interaction_day":0,"trust_bp":100,"daily_trust_gained_bp":0,"species":"TownCat","tier":"Shy","daily_interactions":0,"favorite_flags":16,"reunion_ready":false}"#,
            r#"{"companion_id":1,"last_interaction_day":0,"trust_bp":200,"daily_trust_gained_bp":200,"species":"TownCat","tier":"Shy","daily_interactions":0,"favorite_flags":0,"reunion_ready":false}"#,
            r#"{"companion_id":1,"last_interaction_day":0,"trust_bp":100,"daily_trust_gained_bp":200,"species":"TownCat","tier":"Shy","daily_interactions":1,"favorite_flags":0,"reunion_ready":false}"#,
        ];
        for payload in invalid_payloads {
            assert!(
                serde_json::from_str::<CompanionBond>(payload).is_err(),
                "corrupt companion bond payload must be rejected: {payload}"
            );
        }
    }

    #[test]
    fn bioindicator_cue_exhaustive_table_and_zero_heap_allocations() {
        let mut seen = [false; 7];
        let weathers = [
            Weather::Clear,
            Weather::Breeze,
            Weather::Rain,
            Weather::Storm,
        ];
        let times = [
            TimeOfDay::Dawn,
            TimeOfDay::Morning,
            TimeOfDay::Midday,
            TimeOfDay::Dusk,
            TimeOfDay::Night,
        ];

        // Verify exact semantic cues for canonical cases.
        assert_eq!(
            bioindicator_cue(Weather::Clear, Weather::Rain, TimeOfDay::Midday),
            BioindicatorCue::LowSwallows
        );
        assert_eq!(
            bioindicator_cue(Weather::Breeze, Weather::Rain, TimeOfDay::Dusk),
            BioindicatorCue::LowSwallows
        );
        assert_eq!(
            bioindicator_cue(Weather::Rain, Weather::Storm, TimeOfDay::Morning),
            BioindicatorCue::ShelteredCat
        );
        assert_eq!(
            bioindicator_cue(Weather::Storm, Weather::Clear, TimeOfDay::Midday),
            BioindicatorCue::ShelteredCat
        );
        assert_eq!(
            bioindicator_cue(Weather::Clear, Weather::Clear, TimeOfDay::Dusk),
            BioindicatorCue::DuskFireflies
        );
        assert_eq!(
            bioindicator_cue(Weather::Clear, Weather::Clear, TimeOfDay::Midday),
            BioindicatorCue::SunnyStretch
        );
        assert_eq!(
            bioindicator_cue(Weather::Rain, Weather::Breeze, TimeOfDay::Midday),
            BioindicatorCue::ClearingOtters
        );
        assert_eq!(
            bioindicator_cue(Weather::Breeze, Weather::Clear, TimeOfDay::Morning),
            BioindicatorCue::HighSwallows
        );
        assert_eq!(
            bioindicator_cue(Weather::Clear, Weather::Clear, TimeOfDay::Night),
            BioindicatorCue::QuietPerch
        );

        // Exhaustively sweep all 80 combinations + WorldClock lookahead under
        // counting allocator to prove 0 heap allocations.
        let (_, alloc) = heap::allocated(|| {
            for &cur in &weathers {
                for &next in &weathers {
                    for &tod in &times {
                        let cue = bioindicator_cue(cur, next, tod);
                        seen[cue as usize] = true;
                        // Storm active or imminent ALWAYS yields ShelteredCat.
                        if cur == Weather::Storm || next == Weather::Storm {
                            assert_eq!(cue, BioindicatorCue::ShelteredCat);
                        }
                        // Calmer -> Rain ALWAYS yields LowSwallows.
                        if cur < Weather::Rain && next == Weather::Rain {
                            assert_eq!(cue, BioindicatorCue::LowSwallows);
                        }
                    }
                }
            }
            for tick in (0..DAY_TICKS * 4).step_by(300) {
                let _ = bioindicator_cue_at(42, tick);
            }
        });
        assert_eq!(alloc.calls, 0);
        assert_eq!(alloc.bytes, 0);
        assert_eq!(seen, [true; 7]);
    }

    proptest! {
        #[test]
        fn prop_companion_trust_is_monotonic_bounded_and_fast_forward_invariant(
            seed in any::<u64>(),
            companion_id in any::<u32>(),
            start_day in 0u32..=100_000u32,
            ops in prop::collection::vec(
                (interaction_strategy(), 0u32..=50_000u32, any::<bool>()),
                1..=64,
            ),
        ) {
            let mut bond = CompanionBond::seeded(seed, companion_id, start_day);
            let mut day = start_day;

            for (kind, gap_days, do_fast_forward) in ops {
                let prev_trust = bond.trust_bp();
                let prev_tier = bond.tier();

                if do_fast_forward {
                    bond.fast_forward(gap_days);
                    day = day.saturating_add(gap_days);
                    prop_assert_eq!(bond.trust_bp(), prev_trust);
                    prop_assert_eq!(bond.tier(), prev_tier);
                } else {
                    day = day.saturating_add(gap_days % 5);
                    let out = bond.interact(kind, day);
                    prop_assert!(bond.trust_bp() >= prev_trust);
                    prop_assert!(bond.tier() >= prev_tier);
                    prop_assert_eq!(out.trust_bp, bond.trust_bp());
                    prop_assert_eq!(out.tier, bond.tier());
                }

                prop_assert!(bond.trust_bp() <= MAX_TRUST_BP);
                prop_assert!(bond.daily_trust_gained_bp() <= DAILY_TRUST_CAP_BP);
                prop_assert!(bond.daily_interactions() <= MAX_DAILY_INTERACTIONS);
                prop_assert_eq!(bond.tier(), BondTier::from_trust_bp(bond.trust_bp()));
            }

            // Fast-forward partition equivalence: ff(a); ff(b) == ff(a + b).
            let mut split = bond;
            split.fast_forward(3_700);
            split.fast_forward(6_300);
            let mut combined = bond;
            combined.fast_forward(10_000);
            prop_assert_eq!(split, combined);
            prop_assert_eq!(combined.trust_bp(), bond.trust_bp());
            prop_assert_eq!(combined.tier(), bond.tier());

            // Checked serde roundtrip for every reachable bond.
            let encoded = serde_json::to_string(&bond).unwrap();
            let decoded: CompanionBond = serde_json::from_str(&encoded).unwrap();
            prop_assert_eq!(decoded, bond);
        }

        #[test]
        fn prop_bioindicator_cue_is_deterministic_and_priority_sound(
            cur in weather_strategy(),
            next in weather_strategy(),
            tod in time_strategy(),
            seed in any::<u64>(),
            tick in any::<u64>(),
        ) {
            let a = bioindicator_cue(cur, next, tod);
            let b = bioindicator_cue(cur, next, tod);
            prop_assert_eq!(a, b);
            if cur == Weather::Storm || next == Weather::Storm {
                prop_assert_eq!(a, BioindicatorCue::ShelteredCat);
            } else if cur < Weather::Rain && next == Weather::Rain {
                prop_assert_eq!(a, BioindicatorCue::LowSwallows);
            }
            // WorldClock lookahead wrapper never overflows even near u64::MAX.
            let c1 = bioindicator_cue_at(seed, tick);
            let c2 = bioindicator_cue_at(seed, tick);
            prop_assert_eq!(c1, c2);
        }

        #[test]
        fn prop_checked_serde_rejects_corrupt_companion_bonds(
            species in species_strategy(),
            bad_trust in (MAX_TRUST_BP + 1)..=u16::MAX,
            bad_daily in (DAILY_TRUST_CAP_BP + 1)..=u16::MAX,
            bad_count in (MAX_DAILY_INTERACTIONS + 1)..=u8::MAX,
        ) {
            let species_json = serde_json::to_string(&species).unwrap();
            let p_trust = format!(
                r#"{{"companion_id":1,"last_interaction_day":0,"trust_bp":{bad_trust},"daily_trust_gained_bp":0,"species":{species_json},"tier":"Bonded","daily_interactions":0,"favorite_flags":0,"reunion_ready":false}}"#
            );
            prop_assert!(serde_json::from_str::<CompanionBond>(&p_trust).is_err());

            let p_daily = format!(
                r#"{{"companion_id":1,"last_interaction_day":0,"trust_bp":1000,"daily_trust_gained_bp":{bad_daily},"species":{species_json},"tier":"Shy","daily_interactions":1,"favorite_flags":0,"reunion_ready":false}}"#
            );
            prop_assert!(serde_json::from_str::<CompanionBond>(&p_daily).is_err());

            let p_count = format!(
                r#"{{"companion_id":1,"last_interaction_day":0,"trust_bp":1000,"daily_trust_gained_bp":100,"species":{species_json},"tier":"Shy","daily_interactions":{bad_count},"favorite_flags":0,"reunion_ready":false}}"#
            );
            prop_assert!(serde_json::from_str::<CompanionBond>(&p_count).is_err());
        }
    }
}
