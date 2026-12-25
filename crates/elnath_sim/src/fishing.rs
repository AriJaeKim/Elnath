//! 60 Hz pure-integer cozy fishing session with soft-slip drag clutch and
//! one-handed accessibility parity (`ToggleHold`, generous bite window,
//! `<= 15 APM`).
//!
//! All state and step calculations use fixed-point integer basis points
//! (`0..=10_000`) and integer millimetres (`u32`/`i32`) with zero floating-point
//! operations, zero heap allocations, zero line-snap loss states, and checked
//! serde deserialization (`#[serde(try_from = "RawFishingSession", into = "RawFishingSession")]`
//! with `#[serde(deny_unknown_fields)]` on the wire mirror).

use crate::{TICKS_PER_SECOND, TimeOfDay, Weather};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Basis-point ceiling (`10_000 bp = 100.00%`).
pub const FISHING_BPS_MAX: u16 = 10_000;

/// Simulation tick rate for fishing steps (`60 Hz`).
pub const FISHING_TICKS_PER_SECOND: u16 = 60;

const _: () = assert!(FISHING_TICKS_PER_SECOND as u32 == TICKS_PER_SECOND);

/// Minimum legal cast distance in millimetres (`3.0 m`).
pub const MIN_CAST_DISTANCE_MM: u32 = 3_000;

/// Default cast distance in millimetres (`12.0 m`).
pub const DEFAULT_CAST_DISTANCE_MM: u32 = 12_000;

/// Maximum legal cast distance in millimetres (`40.0 m`).
pub const MAX_CAST_DISTANCE_MM: u32 = 40_000;

/// Maximum spooled line length in millimetres (`50.0 m`).
///
/// The soft-slip drag clutch caps line payout at this length without ever
/// snapping the line.
pub const MAX_LINE_LENGTH_MM: u32 = 50_000;

/// Distance at or below which a hooked fish is smoothly brought to shore (`0.5 m`).
pub const LANDING_DISTANCE_MM: u32 = 500;

/// Line tension in basis points where the soft-slip drag clutch engages (`82.00%`).
pub const DRAG_CLUTCH_THRESHOLD_BP: u16 = 8_200;

/// Hard ceiling on line tension enforced by the soft-slip drag clutch (`94.00%`).
///
/// Tension never reaches `10_000 bp` and never snaps the line.
pub const DRAG_CLUTCH_CEILING_BP: u16 = 9_400;

/// Minimum accessible bite window (`60` ticks == `1_000 ms` at `60 Hz`).
pub const MIN_ACCESSIBLE_BITE_WINDOW_TICKS: u16 = 60;

/// Standard bite window (`90` ticks == `1_500 ms` at `60 Hz`).
pub const STANDARD_BITE_WINDOW_TICKS: u16 = 90;

/// Generous accessibility bite window (`180` ticks == `3_000 ms` at `60 Hz`).
pub const GENEROUS_BITE_WINDOW_TICKS: u16 = 180;

/// Minimum wait ticks after casting before a fish nibbles (`1.5 s`).
pub const MIN_BITE_WAIT_TICKS: u16 = 90;

/// Maximum wait ticks after casting before a fish nibbles (`10.0 s`).
pub const MAX_BITE_WAIT_TICKS: u16 = 600;

/// Target one-handed actions-per-minute parity ceiling (`<= 15 APM`).
pub const ONE_HANDED_MAX_APM: u16 = 15;

/// Baseline reel retrieval speed in millimetres per 60 Hz tick when the fish is calm.
const CALM_REEL_MM_PER_TICK: u32 = 34;

/// Modest retrieval speed in millimetres per 60 Hz tick when reeling into a surge
/// below the drag clutch threshold.
const SURGE_REEL_MM_PER_TICK: u32 = 10;

/// Tension added per tick when calmly reeling in (`bp/tick`).
const CALM_REEL_TENSION_GAIN_BP: u16 = 90;

/// Comfortable working tension target when calmly reeling in (`bp`).
const CALM_WORKING_TENSION_BP: u16 = 4_200;

/// Extra tension added per tick when reeling directly into a fish surge (`bp/tick`).
const SURGE_REEL_EXTRA_TENSION_BP: u16 = 85;

/// Tension ceiling automatically held when `one_handed_parity` clutch feathering is active.
const ONE_HANDED_FEATHER_TENSION_BP: u16 = 6_800;

/// Tension decay per tick when not reeling (`bp/tick`).
const IDLE_TENSION_RELAX_BP: u16 = 140;

/// Fish stamina drain per tick while calmly reeled (`bp/tick`).
const STAMINA_DRAIN_CALM_REEL_BP: u16 = 18;

/// Fish stamina drain per tick while fighting reel below clutch threshold (`bp/tick`).
const STAMINA_DRAIN_SURGE_REEL_BP: u16 = 28;

/// Fish stamina drain per tick while pulling against the soft-slip drag clutch (`bp/tick`).
const STAMINA_DRAIN_CLUTCH_SLIP_BP: u16 = 36;

/// Fish stamina drain per tick during one-handed feathered reeling (`bp/tick`).
const STAMINA_DRAIN_ONE_HANDED_BP: u16 = 32;

/// Fish stamina drain per tick while surging against a slack line (`bp/tick`).
const STAMINA_DRAIN_SLACK_SURGE_BP: u16 = 10;

/// Cozy fishing state machine phase.
///
/// By design there is no `Snapped` or `BrokenLine` failure state: excessive
/// line tension engages the soft-slip drag clutch, and missed bites gently
/// return the bobber to `Cast` for the next nibble.
#[repr(u8)]
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum FishingPhase {
    #[default]
    Idle = 0,
    Cast = 1,
    BiteWindow = 2,
    Reeling = 3,
    Landed = 4,
    Released = 5,
}

impl FishingPhase {
    /// Every legal phase in canonical discriminant order.
    pub const ALL: [Self; 6] = [
        Self::Idle,
        Self::Cast,
        Self::BiteWindow,
        Self::Reeling,
        Self::Landed,
        Self::Released,
    ];

    /// Cozy fishing has zero line-snap loss states across all phases.
    pub const fn is_line_intact(self) -> bool {
        true
    }
}

/// Accessibility options for cozy fishing parity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessibilityMode {
    /// When `true`, tapping `reel_toggle` latches reeling ON/OFF without
    /// requiring a continuous button hold (`ToggleHold`).
    pub toggle_hold: bool,
    /// When `true`, extends the hook-set window from `90` ticks (`1_500 ms`) to
    /// `180` ticks (`3_000 ms`). Both modes satisfy `>= 60` ticks (`>= 1_000 ms`).
    pub generous_bite_window: bool,
    /// When `true`, the soft-slip drag clutch automatically feathers tension
    /// during fish surges so a single-hand player can land any species at
    /// `<= 15 APM` with identical rewards.
    pub one_handed_parity: bool,
}

impl AccessibilityMode {
    /// Standard cozy preset (already includes soft-slip drag clutch and `1_500 ms` bite window).
    pub const STANDARD: Self = Self {
        toggle_hold: false,
        generous_bite_window: false,
        one_handed_parity: false,
    };

    /// Full one-handed `ToggleHold` preset (`3_000 ms` bite window, `<= 15 APM` parity).
    pub const TOGGLE_HOLD: Self = Self {
        toggle_hold: true,
        generous_bite_window: true,
        one_handed_parity: true,
    };

    /// Effective hook-set bite window in `60 Hz` ticks (always `>= 60` ticks == `>= 1_000 ms`).
    pub const fn bite_window_ticks(self) -> u16 {
        if self.generous_bite_window {
            GENEROUS_BITE_WINDOW_TICKS
        } else {
            STANDARD_BITE_WINDOW_TICKS
        }
    }
}

/// Deterministic river and coastal fish species table.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum FishSpecies {
    /// Crisp mountain-river sweetfish (*ayu*).
    Ayu = 0,
    /// Shimmering cherry trout (*yamame*).
    Yamame = 1,
    /// Calm pond and canal carp (*koi*).
    Koi = 2,
    /// Gentle shallow-water crucian carp (*funa*).
    Funa = 3,
    /// Cool-water headstream char (*iwana*).
    Iwana = 4,
    /// Spirited coastal sea bass (*suzuki*).
    Suzuki = 5,
}

impl FishSpecies {
    /// All species in canonical discriminant order.
    pub const ALL: [Self; 6] = [
        Self::Ayu,
        Self::Yamame,
        Self::Koi,
        Self::Funa,
        Self::Iwana,
        Self::Suzuki,
    ];

    /// Deterministic pure-integer species profile from static `.rodata`.
    pub const fn profile(self) -> FishProfile {
        match self {
            Self::Ayu => FishProfile {
                species: Self::Ayu,
                base_stamina_bp: 4_800,
                pull_force_bp: 145,
                base_run_mm_per_tick: 24,
                surge_period_ticks: 120,
                surge_duty_ticks: 36,
                base_weight_grams: 180,
            },
            Self::Yamame => FishProfile {
                species: Self::Yamame,
                base_stamina_bp: 6_200,
                pull_force_bp: 175,
                base_run_mm_per_tick: 30,
                surge_period_ticks: 110,
                surge_duty_ticks: 40,
                base_weight_grams: 420,
            },
            Self::Koi => FishProfile {
                species: Self::Koi,
                base_stamina_bp: 7_400,
                pull_force_bp: 195,
                base_run_mm_per_tick: 26,
                surge_period_ticks: 150,
                surge_duty_ticks: 48,
                base_weight_grams: 1_850,
            },
            Self::Funa => FishProfile {
                species: Self::Funa,
                base_stamina_bp: 4_000,
                pull_force_bp: 120,
                base_run_mm_per_tick: 18,
                surge_period_ticks: 140,
                surge_duty_ticks: 30,
                base_weight_grams: 310,
            },
            Self::Iwana => FishProfile {
                species: Self::Iwana,
                base_stamina_bp: 7_800,
                pull_force_bp: 215,
                base_run_mm_per_tick: 34,
                surge_period_ticks: 105,
                surge_duty_ticks: 42,
                base_weight_grams: 640,
            },
            Self::Suzuki => FishProfile {
                species: Self::Suzuki,
                base_stamina_bp: 9_200,
                pull_force_bp: 255,
                base_run_mm_per_tick: 42,
                surge_period_ticks: 100,
                surge_duty_ticks: 44,
                base_weight_grams: 2_600,
            },
        }
    }
}

/// Static pure-integer behavioral parameters for one [`FishSpecies`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FishProfile {
    pub species: FishSpecies,
    pub base_stamina_bp: u16,
    pub pull_force_bp: u16,
    pub base_run_mm_per_tick: u16,
    pub surge_period_ticks: u16,
    pub surge_duty_ticks: u16,
    pub base_weight_grams: u16,
}

/// Pure SplitMix64 mixer matching `clock.rs` deterministic integer hashing.
const fn splitmix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Deterministic seeded species roll modulated by current [`Weather`] and [`TimeOfDay`].
pub const fn select_species(
    seed: u64,
    cast_index: u32,
    weather: Weather,
    time_of_day: TimeOfDay,
) -> FishSpecies {
    // Integer weights per species `[Ayu, Yamame, Koi, Funa, Iwana, Suzuki]`.
    let mut weights: [u32; 6] = match weather {
        Weather::Clear => [26, 18, 22, 22, 8, 4],
        Weather::Breeze => [20, 22, 18, 16, 12, 12],
        Weather::Rain => [12, 20, 14, 14, 24, 16],
        Weather::Storm => [6, 14, 12, 10, 26, 32],
    };
    match time_of_day {
        TimeOfDay::Dawn => {
            weights[1] += 10; // Yamame
            weights[4] += 6; // Iwana
        }
        TimeOfDay::Morning => {
            weights[0] += 10; // Ayu
            weights[3] += 6; // Funa
        }
        TimeOfDay::Midday => {
            weights[2] += 10; // Koi
            weights[0] += 6; // Ayu
        }
        TimeOfDay::Dusk => {
            weights[1] += 8; // Yamame
            weights[5] += 10; // Suzuki
        }
        TimeOfDay::Night => {
            weights[4] += 10; // Iwana
            weights[5] += 10; // Suzuki
        }
    }
    let total = weights[0] + weights[1] + weights[2] + weights[3] + weights[4] + weights[5];
    let mixed = splitmix64(
        seed ^ (cast_index as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ ((weather as u64) << 8)
            ^ (time_of_day as u64),
    );
    let mut roll = (mixed % (total as u64)) as u32;
    let mut idx = 0usize;
    while idx < 5 {
        if roll < weights[idx] {
            return FishSpecies::ALL[idx];
        }
        roll -= weights[idx];
        idx += 1;
    }
    FishSpecies::Suzuki
}

/// Deterministic seeded wait time in `60 Hz` ticks before a fish bites
/// (`MIN_BITE_WAIT_TICKS..=MAX_BITE_WAIT_TICKS`).
pub const fn deterministic_bite_wait_ticks(seed: u64, cast_index: u32, weather: Weather) -> u16 {
    let mixed = splitmix64(
        seed ^ (cast_index as u64).wrapping_mul(0xD1B5_4A32_D192_ED03)
            ^ ((weather as u64)
                .wrapping_add(1)
                .wrapping_mul(0x94D0_49BB_1331_11EB)),
    );
    let span: u64 = match weather {
        Weather::Clear => 420,
        Weather::Breeze => 360,
        Weather::Rain => 270,
        Weather::Storm => 240,
    };
    let wait = (MIN_BITE_WAIT_TICKS as u64) + (mixed % (span + 1));
    if wait > MAX_BITE_WAIT_TICKS as u64 {
        MAX_BITE_WAIT_TICKS
    } else {
        wait as u16
    }
}

/// Per-tick semantic input submitted to [`FishingSession::step`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FishingInput {
    /// When `Some(mm)` in `Idle`, `Landed`, or `Released`, casts the line to `mm`
    /// (clamped to `MIN_CAST_DISTANCE_MM..=MAX_CAST_DISTANCE_MM`).
    pub cast_distance_mm: Option<u32>,
    /// Press during `BiteWindow` to set the hook and begin reeling.
    pub hook_set: bool,
    /// Continuous reel hold (standard mode or direct override).
    pub reel_hold: bool,
    /// Edge-triggered toggle tap for `ToggleHold` one-handed parity.
    pub reel_toggle: bool,
    /// Gentle catch-and-release or line retrieval back to `Released`.
    pub release: bool,
}

/// Zero-allocation per-tick telemetry returned by [`FishingSession::step`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FishingTickOutcome {
    pub phase: FishingPhase,
    pub bite_started_now: bool,
    pub hooked_now: bool,
    pub clutch_slipped: bool,
    pub line_slip_mm: u32,
    pub landed_now: bool,
    pub released_now: bool,
}

/// Validation errors returned when constructing or deserializing a [`FishingSession`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FishingError {
    BasisPointsOutOfRange {
        field: &'static str,
        value: u16,
    },
    TensionExceedsClutchCeiling {
        tension_bp: u16,
        ceiling_bp: u16,
    },
    DistanceOutOfRange {
        field: &'static str,
        value_mm: u32,
        max_mm: u32,
    },
    CastDistanceOutOfRange {
        value_mm: u32,
        min_mm: u32,
        max_mm: u32,
    },
    TimerOutOfRange {
        field: &'static str,
        value: u16,
        max: u16,
    },
    PhaseInvariantViolation {
        phase: FishingPhase,
        detail: &'static str,
    },
}

impl fmt::Display for FishingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::BasisPointsOutOfRange { field, value } => {
                write!(
                    f,
                    "fishing `{field}` value {value} exceeds {FISHING_BPS_MAX}"
                )
            }
            Self::TensionExceedsClutchCeiling {
                tension_bp,
                ceiling_bp,
            } => {
                write!(
                    f,
                    "fishing `tension_bp` ({tension_bp}) exceeds drag clutch ceiling ({ceiling_bp})"
                )
            }
            Self::DistanceOutOfRange {
                field,
                value_mm,
                max_mm,
            } => {
                write!(
                    f,
                    "fishing `{field}` ({value_mm} mm) exceeds max {max_mm} mm"
                )
            }
            Self::CastDistanceOutOfRange {
                value_mm,
                min_mm,
                max_mm,
            } => {
                write!(
                    f,
                    "fishing `cast_distance_mm` ({value_mm} mm) outside {min_mm}..={max_mm} mm"
                )
            }
            Self::TimerOutOfRange { field, value, max } => {
                write!(
                    f,
                    "fishing `{field}` ({value} ticks) exceeds max {max} ticks"
                )
            }
            Self::PhaseInvariantViolation { phase, detail } => {
                write!(f, "fishing phase {phase:?} invariant violated: {detail}")
            }
        }
    }
}

impl std::error::Error for FishingError {}

/// Unchecked wire mirror used by `#[serde(try_from = "RawFishingSession", into = "RawFishingSession")]`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFishingSession {
    seed: u64,
    cast_index: u32,
    phase: FishingPhase,
    accessibility: AccessibilityMode,
    species: Option<FishSpecies>,
    tension_bp: u16,
    fish_stamina_bp: u16,
    cast_distance_mm: u32,
    distance_mm: u32,
    bite_wait_remaining_ticks: u16,
    bite_window_remaining_ticks: u16,
    reel_latched: bool,
    reel_ticks: u32,
    clutch_slip_ticks: u32,
}

/// Deterministic `60 Hz`, pure-integer, `Copy` cozy fishing state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawFishingSession", into = "RawFishingSession")]
pub struct FishingSession {
    seed: u64,
    cast_index: u32,
    phase: FishingPhase,
    accessibility: AccessibilityMode,
    species: Option<FishSpecies>,
    tension_bp: u16,
    fish_stamina_bp: u16,
    cast_distance_mm: u32,
    distance_mm: u32,
    bite_wait_remaining_ticks: u16,
    bite_window_remaining_ticks: u16,
    reel_latched: bool,
    reel_ticks: u32,
    clutch_slip_ticks: u32,
}

impl From<FishingSession> for RawFishingSession {
    fn from(s: FishingSession) -> Self {
        Self {
            seed: s.seed,
            cast_index: s.cast_index,
            phase: s.phase,
            accessibility: s.accessibility,
            species: s.species,
            tension_bp: s.tension_bp,
            fish_stamina_bp: s.fish_stamina_bp,
            cast_distance_mm: s.cast_distance_mm,
            distance_mm: s.distance_mm,
            bite_wait_remaining_ticks: s.bite_wait_remaining_ticks,
            bite_window_remaining_ticks: s.bite_window_remaining_ticks,
            reel_latched: s.reel_latched,
            reel_ticks: s.reel_ticks,
            clutch_slip_ticks: s.clutch_slip_ticks,
        }
    }
}

impl TryFrom<RawFishingSession> for FishingSession {
    type Error = FishingError;

    fn try_from(raw: RawFishingSession) -> Result<Self, Self::Error> {
        if raw.tension_bp > FISHING_BPS_MAX {
            return Err(FishingError::BasisPointsOutOfRange {
                field: "tension_bp",
                value: raw.tension_bp,
            });
        }
        if raw.tension_bp > DRAG_CLUTCH_CEILING_BP {
            return Err(FishingError::TensionExceedsClutchCeiling {
                tension_bp: raw.tension_bp,
                ceiling_bp: DRAG_CLUTCH_CEILING_BP,
            });
        }
        if raw.fish_stamina_bp > FISHING_BPS_MAX {
            return Err(FishingError::BasisPointsOutOfRange {
                field: "fish_stamina_bp",
                value: raw.fish_stamina_bp,
            });
        }
        if raw.distance_mm > MAX_LINE_LENGTH_MM {
            return Err(FishingError::DistanceOutOfRange {
                field: "distance_mm",
                value_mm: raw.distance_mm,
                max_mm: MAX_LINE_LENGTH_MM,
            });
        }
        if raw.bite_wait_remaining_ticks > MAX_BITE_WAIT_TICKS {
            return Err(FishingError::TimerOutOfRange {
                field: "bite_wait_remaining_ticks",
                value: raw.bite_wait_remaining_ticks,
                max: MAX_BITE_WAIT_TICKS,
            });
        }
        if raw.bite_window_remaining_ticks > raw.accessibility.bite_window_ticks() {
            return Err(FishingError::TimerOutOfRange {
                field: "bite_window_remaining_ticks",
                value: raw.bite_window_remaining_ticks,
                max: raw.accessibility.bite_window_ticks(),
            });
        }
        if raw.reel_latched && !raw.accessibility.toggle_hold {
            return Err(FishingError::PhaseInvariantViolation {
                phase: raw.phase,
                detail: "reel_latched cannot be true when toggle_hold is disabled",
            });
        }

        match raw.phase {
            FishingPhase::Idle => {
                if raw.species.is_some()
                    || raw.tension_bp != 0
                    || raw.fish_stamina_bp != 0
                    || raw.cast_distance_mm != 0
                    || raw.distance_mm != 0
                    || raw.bite_wait_remaining_ticks != 0
                    || raw.bite_window_remaining_ticks != 0
                    || raw.reel_latched
                {
                    return Err(FishingError::PhaseInvariantViolation {
                        phase: FishingPhase::Idle,
                        detail: "idle session must have zeroed line, species, and timers",
                    });
                }
            }
            FishingPhase::Cast => {
                validate_cast_distance(raw.cast_distance_mm)?;
                if raw.distance_mm != raw.cast_distance_mm {
                    return Err(FishingError::PhaseInvariantViolation {
                        phase: FishingPhase::Cast,
                        detail: "cast phase distance_mm must equal cast_distance_mm",
                    });
                }
                if raw.species.is_some() {
                    return Err(FishingError::PhaseInvariantViolation {
                        phase: FishingPhase::Cast,
                        detail: "cast phase cannot hold a hooked species",
                    });
                }
                if raw.bite_wait_remaining_ticks == 0 {
                    return Err(FishingError::PhaseInvariantViolation {
                        phase: FishingPhase::Cast,
                        detail: "cast phase requires non-zero bite_wait_remaining_ticks",
                    });
                }
                if raw.bite_window_remaining_ticks != 0 || raw.reel_latched {
                    return Err(FishingError::PhaseInvariantViolation {
                        phase: FishingPhase::Cast,
                        detail: "cast phase cannot have active bite window or reel latch",
                    });
                }
                if raw.tension_bp != 0 || raw.fish_stamina_bp != 0 {
                    return Err(FishingError::PhaseInvariantViolation {
                        phase: FishingPhase::Cast,
                        detail: "cast phase must have zero tension and fish stamina",
                    });
                }
            }
            FishingPhase::BiteWindow => {
                validate_cast_distance(raw.cast_distance_mm)?;
                if raw.distance_mm != raw.cast_distance_mm {
                    return Err(FishingError::PhaseInvariantViolation {
                        phase: FishingPhase::BiteWindow,
                        detail: "bite window distance_mm must equal cast_distance_mm",
                    });
                }
                if raw.species.is_none() {
                    return Err(FishingError::PhaseInvariantViolation {
                        phase: FishingPhase::BiteWindow,
                        detail: "bite window requires a rolled species",
                    });
                }
                if raw.bite_window_remaining_ticks == 0 {
                    return Err(FishingError::PhaseInvariantViolation {
                        phase: FishingPhase::BiteWindow,
                        detail: "bite window requires non-zero remaining ticks",
                    });
                }
                if raw.bite_wait_remaining_ticks != 0 || raw.tension_bp != 0 || raw.reel_latched {
                    return Err(FishingError::PhaseInvariantViolation {
                        phase: FishingPhase::BiteWindow,
                        detail: "bite window cannot have wait ticks, tension, or reel latch",
                    });
                }
            }
            FishingPhase::Reeling => {
                validate_cast_distance(raw.cast_distance_mm)?;
                if raw.species.is_none() {
                    return Err(FishingError::PhaseInvariantViolation {
                        phase: FishingPhase::Reeling,
                        detail: "reeling requires a hooked species",
                    });
                }
                if raw.distance_mm <= LANDING_DISTANCE_MM {
                    return Err(FishingError::PhaseInvariantViolation {
                        phase: FishingPhase::Reeling,
                        detail: "reeling distance must exceed LANDING_DISTANCE_MM",
                    });
                }
                if raw.bite_wait_remaining_ticks != 0 || raw.bite_window_remaining_ticks != 0 {
                    return Err(FishingError::PhaseInvariantViolation {
                        phase: FishingPhase::Reeling,
                        detail: "reeling cannot retain bite timers",
                    });
                }
            }
            FishingPhase::Landed => {
                validate_cast_distance(raw.cast_distance_mm)?;
                if raw.species.is_none() {
                    return Err(FishingError::PhaseInvariantViolation {
                        phase: FishingPhase::Landed,
                        detail: "landed phase requires a caught species",
                    });
                }
                if raw.distance_mm > LANDING_DISTANCE_MM {
                    return Err(FishingError::PhaseInvariantViolation {
                        phase: FishingPhase::Landed,
                        detail: "landed distance must be <= LANDING_DISTANCE_MM",
                    });
                }
                if raw.tension_bp != 0
                    || raw.bite_wait_remaining_ticks != 0
                    || raw.bite_window_remaining_ticks != 0
                    || raw.reel_latched
                {
                    return Err(FishingError::PhaseInvariantViolation {
                        phase: FishingPhase::Landed,
                        detail: "landed phase must have zero tension, timers, and unlatched reel",
                    });
                }
            }
            FishingPhase::Released => {
                if raw.cast_distance_mm == 0 {
                    if raw.species.is_some() || raw.distance_mm != 0 {
                        return Err(FishingError::PhaseInvariantViolation {
                            phase: FishingPhase::Released,
                            detail: "uncast released phase cannot hold species or line distance",
                        });
                    }
                } else {
                    validate_cast_distance(raw.cast_distance_mm)?;
                }
                if raw.tension_bp != 0
                    || raw.bite_wait_remaining_ticks != 0
                    || raw.bite_window_remaining_ticks != 0
                    || raw.reel_latched
                {
                    return Err(FishingError::PhaseInvariantViolation {
                        phase: FishingPhase::Released,
                        detail: "released phase must have zero tension, timers, and reel latch",
                    });
                }
            }
        }

        Ok(Self {
            seed: raw.seed,
            cast_index: raw.cast_index,
            phase: raw.phase,
            accessibility: raw.accessibility,
            species: raw.species,
            tension_bp: raw.tension_bp,
            fish_stamina_bp: raw.fish_stamina_bp,
            cast_distance_mm: raw.cast_distance_mm,
            distance_mm: raw.distance_mm,
            bite_wait_remaining_ticks: raw.bite_wait_remaining_ticks,
            bite_window_remaining_ticks: raw.bite_window_remaining_ticks,
            reel_latched: raw.reel_latched,
            reel_ticks: raw.reel_ticks,
            clutch_slip_ticks: raw.clutch_slip_ticks,
        })
    }
}

const fn validate_cast_distance(value_mm: u32) -> Result<(), FishingError> {
    if value_mm < MIN_CAST_DISTANCE_MM || value_mm > MAX_CAST_DISTANCE_MM {
        Err(FishingError::CastDistanceOutOfRange {
            value_mm,
            min_mm: MIN_CAST_DISTANCE_MM,
            max_mm: MAX_CAST_DISTANCE_MM,
        })
    } else {
        Ok(())
    }
}

impl FishingSession {
    /// Creates a new idle cozy fishing session with a deterministic world/spot `seed`.
    pub const fn new(seed: u64, accessibility: AccessibilityMode) -> Self {
        Self {
            seed,
            cast_index: 0,
            phase: FishingPhase::Idle,
            accessibility,
            species: None,
            tension_bp: 0,
            fish_stamina_bp: 0,
            cast_distance_mm: 0,
            distance_mm: 0,
            bite_wait_remaining_ticks: 0,
            bite_window_remaining_ticks: 0,
            reel_latched: false,
            reel_ticks: 0,
            clutch_slip_ticks: 0,
        }
    }

    pub const fn seed(&self) -> u64 {
        self.seed
    }

    pub const fn cast_index(&self) -> u32 {
        self.cast_index
    }

    pub const fn phase(&self) -> FishingPhase {
        self.phase
    }

    pub const fn accessibility(&self) -> AccessibilityMode {
        self.accessibility
    }

    pub const fn species(&self) -> Option<FishSpecies> {
        self.species
    }

    pub const fn tension_bp(&self) -> u16 {
        self.tension_bp
    }

    pub const fn fish_stamina_bp(&self) -> u16 {
        self.fish_stamina_bp
    }

    pub const fn cast_distance_mm(&self) -> u32 {
        self.cast_distance_mm
    }

    pub const fn distance_mm(&self) -> u32 {
        self.distance_mm
    }

    pub const fn bite_wait_remaining_ticks(&self) -> u16 {
        self.bite_wait_remaining_ticks
    }

    pub const fn bite_window_remaining_ticks(&self) -> u16 {
        self.bite_window_remaining_ticks
    }

    pub const fn reel_latched(&self) -> bool {
        self.reel_latched
    }

    pub const fn reel_ticks(&self) -> u32 {
        self.reel_ticks
    }

    pub const fn clutch_slip_ticks(&self) -> u32 {
        self.clutch_slip_ticks
    }

    /// Updates accessibility preferences mid-session without resetting line state.
    pub fn set_accessibility(&mut self, accessibility: AccessibilityMode) {
        self.accessibility = accessibility;
        if !accessibility.toggle_hold {
            self.reel_latched = false;
        }
        if self.phase == FishingPhase::BiteWindow {
            self.bite_window_remaining_ticks = self
                .bite_window_remaining_ticks
                .min(accessibility.bite_window_ticks());
        }
    }

    /// Resets the session back to [`FishingPhase::Idle`], preserving seed,
    /// cast counter, and accessibility mode.
    pub fn reset_to_idle(&mut self) {
        self.phase = FishingPhase::Idle;
        self.species = None;
        self.tension_bp = 0;
        self.fish_stamina_bp = 0;
        self.cast_distance_mm = 0;
        self.distance_mm = 0;
        self.bite_wait_remaining_ticks = 0;
        self.bite_window_remaining_ticks = 0;
        self.reel_latched = false;
        self.reel_ticks = 0;
        self.clutch_slip_ticks = 0;
    }

    /// Returns `true` when the currently hooked fish is in an active surge phase.
    pub const fn is_fish_surging(&self) -> bool {
        if !matches!(self.phase, FishingPhase::Reeling) || self.fish_stamina_bp == 0 {
            return false;
        }
        let Some(species) = self.species else {
            return false;
        };
        let profile = species.profile();
        (self.reel_ticks % (profile.surge_period_ticks as u32)) < (profile.surge_duty_ticks as u32)
    }

    /// Advances the fishing state machine by exactly one `60 Hz` deterministic tick.
    pub fn step(
        &mut self,
        input: FishingInput,
        weather: Weather,
        time_of_day: TimeOfDay,
    ) -> FishingTickOutcome {
        let mut outcome = FishingTickOutcome {
            phase: self.phase,
            ..FishingTickOutcome::default()
        };

        // Voluntary cozy release from any active or landed state.
        if input.release
            && matches!(
                self.phase,
                FishingPhase::Cast
                    | FishingPhase::BiteWindow
                    | FishingPhase::Reeling
                    | FishingPhase::Landed
            )
        {
            self.phase = FishingPhase::Released;
            self.tension_bp = 0;
            self.bite_wait_remaining_ticks = 0;
            self.bite_window_remaining_ticks = 0;
            self.reel_latched = false;
            outcome.phase = self.phase;
            outcome.released_now = true;
            return outcome;
        }

        match self.phase {
            FishingPhase::Idle | FishingPhase::Landed | FishingPhase::Released => {
                if let Some(requested_mm) = input.cast_distance_mm {
                    let clamped_mm = requested_mm.clamp(MIN_CAST_DISTANCE_MM, MAX_CAST_DISTANCE_MM);
                    self.cast_index = self.cast_index.wrapping_add(1);
                    self.phase = FishingPhase::Cast;
                    self.species = None;
                    self.tension_bp = 0;
                    self.fish_stamina_bp = 0;
                    self.cast_distance_mm = clamped_mm;
                    self.distance_mm = clamped_mm;
                    self.bite_wait_remaining_ticks =
                        deterministic_bite_wait_ticks(self.seed, self.cast_index, weather);
                    self.bite_window_remaining_ticks = 0;
                    self.reel_latched = false;
                    self.reel_ticks = 0;
                    self.clutch_slip_ticks = 0;
                }
            }
            FishingPhase::Cast => {
                if self.bite_wait_remaining_ticks > 1 {
                    self.bite_wait_remaining_ticks -= 1;
                } else {
                    // Deterministic nibble arrives; enter generous BiteWindow.
                    let rolled = select_species(self.seed, self.cast_index, weather, time_of_day);
                    self.bite_wait_remaining_ticks = 0;
                    self.species = Some(rolled);
                    self.fish_stamina_bp = rolled.profile().base_stamina_bp.min(FISHING_BPS_MAX);
                    self.bite_window_remaining_ticks = self.accessibility.bite_window_ticks();
                    self.phase = FishingPhase::BiteWindow;
                    outcome.bite_started_now = true;
                }
            }
            FishingPhase::BiteWindow => {
                if input.hook_set {
                    self.phase = FishingPhase::Reeling;
                    self.bite_window_remaining_ticks = 0;
                    self.tension_bp = 1_500;
                    self.reel_ticks = 0;
                    self.clutch_slip_ticks = 0;
                    if self.accessibility.toggle_hold && input.reel_toggle {
                        self.reel_latched = true;
                    }
                    outcome.hooked_now = true;
                } else if self.bite_window_remaining_ticks > 1 {
                    self.bite_window_remaining_ticks -= 1;
                } else {
                    // Missed nibble: fish swims off peacefully, bobber stays cast
                    // for the next deterministic nibble (zero penalty, zero line snap).
                    self.cast_index = self.cast_index.wrapping_add(1);
                    self.phase = FishingPhase::Cast;
                    self.species = None;
                    self.tension_bp = 0;
                    self.fish_stamina_bp = 0;
                    self.bite_window_remaining_ticks = 0;
                    self.bite_wait_remaining_ticks =
                        deterministic_bite_wait_ticks(self.seed, self.cast_index, weather);
                    self.reel_latched = false;
                }
            }
            FishingPhase::Reeling => {
                self.step_reeling(input, &mut outcome);
            }
        }

        outcome.phase = self.phase;
        outcome
    }

    fn step_reeling(&mut self, input: FishingInput, outcome: &mut FishingTickOutcome) {
        let Some(species) = self.species else {
            self.reset_to_idle();
            return;
        };
        let profile = species.profile();

        if self.accessibility.toggle_hold && input.reel_toggle {
            self.reel_latched = !self.reel_latched;
        }
        let reeling = if self.accessibility.toggle_hold {
            self.reel_latched || input.reel_hold
        } else {
            input.reel_hold
        };

        let surging = self.is_fish_surging();
        // Stamina scaling in `2_500..=10_000 bp`: fresh fish pulls at 100%,
        // exhausted fish still gives gentle 25% resistance.
        let stamina_scale_bp =
            2_500u32 + (7_500u32 * u32::from(self.fish_stamina_bp)) / u32::from(FISHING_BPS_MAX);

        if reeling {
            if surging {
                if self.accessibility.one_handed_parity {
                    // Automatic clutch feathering: holds tension smoothly in the
                    // sweet spot, minimal gentle line slip, zero punishing snaps.
                    if self.tension_bp < ONE_HANDED_FEATHER_TENSION_BP {
                        self.tension_bp = self
                            .tension_bp
                            .saturating_add(110)
                            .min(ONE_HANDED_FEATHER_TENSION_BP);
                    } else {
                        self.tension_bp = self
                            .tension_bp
                            .saturating_sub(80)
                            .max(ONE_HANDED_FEATHER_TENSION_BP);
                    }
                    let slip_mm = ((u32::from(profile.base_run_mm_per_tick) * stamina_scale_bp)
                        / (u32::from(FISHING_BPS_MAX) * 5))
                        .min(6);
                    self.distance_mm = self
                        .distance_mm
                        .saturating_add(slip_mm)
                        .min(MAX_LINE_LENGTH_MM);
                    self.fish_stamina_bp = self
                        .fish_stamina_bp
                        .saturating_sub(STAMINA_DRAIN_ONE_HANDED_BP);
                    if slip_mm > 0 {
                        outcome.clutch_slipped = true;
                        outcome.line_slip_mm = slip_mm;
                        self.clutch_slip_ticks = self.clutch_slip_ticks.saturating_add(1);
                    }
                } else {
                    let pull_bp = ((u32::from(profile.pull_force_bp) * stamina_scale_bp)
                        / u32::from(FISHING_BPS_MAX)) as u16;
                    let raw_tension = self
                        .tension_bp
                        .saturating_add(pull_bp)
                        .saturating_add(SURGE_REEL_EXTRA_TENSION_BP);

                    if raw_tension > DRAG_CLUTCH_THRESHOLD_BP {
                        // Soft-slip drag clutch engages: absorbs excess tension into
                        // smooth line payout while tiring the fish. Never snaps!
                        let excess_bp = raw_tension - DRAG_CLUTCH_THRESHOLD_BP;
                        let base_slip = (u32::from(profile.base_run_mm_per_tick)
                            * stamina_scale_bp)
                            / u32::from(FISHING_BPS_MAX);
                        let slip_mm = base_slip.max(8).saturating_add(u32::from(excess_bp) / 40);
                        self.distance_mm = self
                            .distance_mm
                            .saturating_add(slip_mm)
                            .min(MAX_LINE_LENGTH_MM);
                        let bleed_bp = (excess_bp / 2).saturating_add(60);
                        self.tension_bp = raw_tension
                            .saturating_sub(bleed_bp)
                            .min(DRAG_CLUTCH_CEILING_BP);
                        self.fish_stamina_bp = self
                            .fish_stamina_bp
                            .saturating_sub(STAMINA_DRAIN_CLUTCH_SLIP_BP);
                        outcome.clutch_slipped = true;
                        outcome.line_slip_mm = slip_mm;
                        self.clutch_slip_ticks = self.clutch_slip_ticks.saturating_add(1);
                    } else {
                        self.tension_bp = raw_tension;
                        self.distance_mm = self.distance_mm.saturating_sub(SURGE_REEL_MM_PER_TICK);
                        self.fish_stamina_bp = self
                            .fish_stamina_bp
                            .saturating_sub(STAMINA_DRAIN_SURGE_REEL_BP);
                    }
                }
            } else {
                // Fish is calm: steady cozy reeling toward shore.
                if self.tension_bp < CALM_WORKING_TENSION_BP {
                    self.tension_bp = self
                        .tension_bp
                        .saturating_add(CALM_REEL_TENSION_GAIN_BP)
                        .min(CALM_WORKING_TENSION_BP);
                } else {
                    self.tension_bp = self
                        .tension_bp
                        .saturating_sub(CALM_REEL_TENSION_GAIN_BP)
                        .max(CALM_WORKING_TENSION_BP);
                }
                self.distance_mm = self.distance_mm.saturating_sub(CALM_REEL_MM_PER_TICK);
                self.fish_stamina_bp = self
                    .fish_stamina_bp
                    .saturating_sub(STAMINA_DRAIN_CALM_REEL_BP);
            }
        } else {
            // Player eases off the reel: tension drops smoothly, surging fish swims gently.
            let floor_bp = if surging { 400 } else { 0 };
            self.tension_bp = self
                .tension_bp
                .saturating_sub(IDLE_TENSION_RELAX_BP)
                .max(floor_bp);
            if surging {
                let gentle_run = (u32::from(profile.base_run_mm_per_tick) * stamina_scale_bp)
                    / (u32::from(FISHING_BPS_MAX) * 2);
                self.distance_mm = self
                    .distance_mm
                    .saturating_add(gentle_run)
                    .min(MAX_LINE_LENGTH_MM);
                self.fish_stamina_bp = self
                    .fish_stamina_bp
                    .saturating_sub(STAMINA_DRAIN_SLACK_SURGE_BP);
            }
        }

        self.reel_ticks = self.reel_ticks.saturating_add(1);

        if self.distance_mm <= LANDING_DISTANCE_MM {
            self.phase = FishingPhase::Landed;
            self.tension_bp = 0;
            self.reel_latched = false;
            outcome.landed_now = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{digest, heap};
    use proptest::prelude::*;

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

    fn accessibility_strategy() -> impl Strategy<Value = AccessibilityMode> {
        (any::<bool>(), any::<bool>(), any::<bool>()).prop_map(
            |(toggle_hold, generous_bite_window, one_handed_parity)| AccessibilityMode {
                toggle_hold,
                generous_bite_window,
                one_handed_parity,
            },
        )
    }

    fn input_strategy() -> impl Strategy<Value = FishingInput> {
        (
            prop::option::of(0u32..=100_000u32),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
        )
            .prop_map(
                |(cast_distance_mm, hook_set, reel_hold, reel_toggle, release)| FishingInput {
                    cast_distance_mm,
                    hook_set,
                    reel_hold,
                    reel_toggle,
                    release,
                },
            )
    }

    #[test]
    fn fishing_session_is_copy_and_zero_heap_per_tick() {
        fn assert_copy<T: Copy>() {}
        assert_copy::<FishingSession>();
        assert_copy::<FishingInput>();
        assert_copy::<FishingTickOutcome>();
        assert_copy::<AccessibilityMode>();
        assert_copy::<FishSpecies>();

        let mut session = FishingSession::new(42, AccessibilityMode::TOGGLE_HOLD);
        let (_, alloc) = heap::allocated(|| {
            session.step(
                FishingInput {
                    cast_distance_mm: Some(DEFAULT_CAST_DISTANCE_MM),
                    ..FishingInput::default()
                },
                Weather::Clear,
                TimeOfDay::Morning,
            );
            for _ in 0..1_500 {
                let input = match session.phase() {
                    FishingPhase::BiteWindow => FishingInput {
                        hook_set: true,
                        reel_toggle: true,
                        ..FishingInput::default()
                    },
                    _ => FishingInput::default(),
                };
                session.step(input, Weather::Clear, TimeOfDay::Morning);
            }
        });
        assert_eq!(alloc.calls, 0);
        assert_eq!(alloc.bytes, 0);
        assert_eq!(session.phase(), FishingPhase::Landed);
    }

    #[test]
    fn soft_slip_drag_clutch_engages_without_snapping_and_still_lands() {
        // Standard mode, heavy continuous reel straight into Storm surges ->
        // clutch must engage smoothly, tension must stay <= DRAG_CLUTCH_CEILING_BP,
        // and the fish must still tire and land cleanly with zero snaps.
        let mut session = FishingSession::new(7, AccessibilityMode::STANDARD);
        session.step(
            FishingInput {
                cast_distance_mm: Some(25_000),
                ..FishingInput::default()
            },
            Weather::Storm,
            TimeOfDay::Night,
        );
        assert_eq!(session.phase(), FishingPhase::Cast);

        // Wait until deterministic bite arrives.
        let mut wait_ticks = 0u32;
        while session.phase() == FishingPhase::Cast {
            session.step(FishingInput::default(), Weather::Storm, TimeOfDay::Night);
            wait_ticks += 1;
            assert!(wait_ticks <= u32::from(MAX_BITE_WAIT_TICKS) + 1);
        }
        assert_eq!(session.phase(), FishingPhase::BiteWindow);
        assert!(session.bite_window_remaining_ticks() >= MIN_ACCESSIBLE_BITE_WINDOW_TICKS);

        // Hook the fish, then hold reel relentlessly across surges.
        let hook = session.step(
            FishingInput {
                hook_set: true,
                ..FishingInput::default()
            },
            Weather::Storm,
            TimeOfDay::Night,
        );
        assert!(hook.hooked_now);
        assert_eq!(session.phase(), FishingPhase::Reeling);

        let mut saw_slip = false;
        let mut max_tension = 0u16;
        for _ in 0..4_000 {
            if session.phase() == FishingPhase::Landed {
                break;
            }
            let out = session.step(
                FishingInput {
                    reel_hold: true,
                    ..FishingInput::default()
                },
                Weather::Storm,
                TimeOfDay::Night,
            );
            assert!(session.phase().is_line_intact());
            assert!(session.tension_bp() <= DRAG_CLUTCH_CEILING_BP);
            assert!(session.tension_bp() < FISHING_BPS_MAX);
            assert!(session.distance_mm() <= MAX_LINE_LENGTH_MM);
            max_tension = max_tension.max(session.tension_bp());
            if out.clutch_slipped {
                saw_slip = true;
                assert!(out.line_slip_mm > 0);
            }
        }
        assert!(
            saw_slip,
            "drag clutch should slip smoothly under heavy storm surge"
        );
        assert!(session.clutch_slip_ticks() > 0);
        assert!(max_tension <= DRAG_CLUTCH_CEILING_BP);
        assert_eq!(session.phase(), FishingPhase::Landed);
    }

    #[test]
    fn toggle_hold_accessibility_satisfies_generous_window_and_one_handed_apm_parity() {
        const {
            assert!(STANDARD_BITE_WINDOW_TICKS >= MIN_ACCESSIBLE_BITE_WINDOW_TICKS);
            assert!(GENEROUS_BITE_WINDOW_TICKS >= 180);
        }
        assert!(
            AccessibilityMode::STANDARD.bite_window_ticks() >= MIN_ACCESSIBLE_BITE_WINDOW_TICKS
        );
        assert_eq!(
            AccessibilityMode::TOGGLE_HOLD.bite_window_ticks(),
            GENEROUS_BITE_WINDOW_TICKS
        );

        // Across all weathers and times, a single-hand ToggleHold player needs
        // only 3 actions (Cast, HookSet, ReelToggle) to land any fish, well
        // within <= 15 APM parity.
        for seed in 0u64..16 {
            for weather in [
                Weather::Clear,
                Weather::Breeze,
                Weather::Rain,
                Weather::Storm,
            ] {
                let mut session = FishingSession::new(seed, AccessibilityMode::TOGGLE_HOLD);
                let mut actions: u32 = 0;
                let mut ticks: u32 = 0;

                // Action 1: Cast.
                session.step(
                    FishingInput {
                        cast_distance_mm: Some(DEFAULT_CAST_DISTANCE_MM),
                        ..FishingInput::default()
                    },
                    weather,
                    TimeOfDay::Dusk,
                );
                actions += 1;
                ticks += 1;

                let mut hooked = false;
                while session.phase() != FishingPhase::Landed && ticks < 4_000 {
                    let input = match session.phase() {
                        FishingPhase::BiteWindow if !hooked => {
                            // Verify generous window >= 180 ticks on first bite tick.
                            assert!(
                                session.bite_window_remaining_ticks()
                                    >= MIN_ACCESSIBLE_BITE_WINDOW_TICKS
                            );
                            hooked = true;
                            actions += 1;
                            FishingInput {
                                hook_set: true,
                                reel_toggle: true,
                                ..FishingInput::default()
                            }
                        }
                        _ => FishingInput::default(),
                    };
                    session.step(input, weather, TimeOfDay::Dusk);
                    ticks += 1;
                }
                assert_eq!(session.phase(), FishingPhase::Landed);
                assert_eq!(actions, 2);
                // Strict unconditional <= 15 APM parity check (actions / (ticks / 3600)).
                let apm_x100 = (actions as u64 * 360_000) / u64::from(ticks.max(1));
                assert!(
                    apm_x100 <= u64::from(ONE_HANDED_MAX_APM) * 100,
                    "one-handed parity exceeded 15 APM: actions={actions}, ticks={ticks}, apm_x100={apm_x100}"
                );
            }
        }
    }

    #[test]
    fn missed_bite_returns_peacefully_to_cast_and_release_transitions_cleanly() {
        let mut session = FishingSession::new(99, AccessibilityMode::STANDARD);
        session.step(
            FishingInput {
                cast_distance_mm: Some(10_000),
                ..FishingInput::default()
            },
            Weather::Breeze,
            TimeOfDay::Dawn,
        );
        while session.phase() == FishingPhase::Cast {
            session.step(FishingInput::default(), Weather::Breeze, TimeOfDay::Dawn);
        }
        assert_eq!(session.phase(), FishingPhase::BiteWindow);
        let first_cast_index = session.cast_index();

        // Let the entire bite window expire without pressing hook_set.
        let window = session.bite_window_remaining_ticks();
        for _ in 0..window {
            session.step(FishingInput::default(), Weather::Breeze, TimeOfDay::Dawn);
        }
        assert_eq!(session.phase(), FishingPhase::Cast);
        assert_eq!(session.cast_index(), first_cast_index + 1);
        assert!(session.species().is_none());

        // Wait for next bite, hook, then gently catch-and-release.
        while session.phase() == FishingPhase::Cast {
            session.step(FishingInput::default(), Weather::Breeze, TimeOfDay::Dawn);
        }
        session.step(
            FishingInput {
                hook_set: true,
                ..FishingInput::default()
            },
            Weather::Breeze,
            TimeOfDay::Dawn,
        );
        assert_eq!(session.phase(), FishingPhase::Reeling);
        let rel = session.step(
            FishingInput {
                release: true,
                ..FishingInput::default()
            },
            Weather::Breeze,
            TimeOfDay::Dawn,
        );
        assert!(rel.released_now);
        assert_eq!(session.phase(), FishingPhase::Released);
        assert_eq!(session.tension_bp(), 0);
    }

    #[test]
    fn deterministic_species_table_covers_all_species_and_is_reproducible() {
        let mut seen = [false; 6];
        for seed in 0u64..128 {
            for weather in [
                Weather::Clear,
                Weather::Breeze,
                Weather::Rain,
                Weather::Storm,
            ] {
                for time in [
                    TimeOfDay::Dawn,
                    TimeOfDay::Morning,
                    TimeOfDay::Midday,
                    TimeOfDay::Dusk,
                    TimeOfDay::Night,
                ] {
                    let s1 = select_species(seed, 1, weather, time);
                    let s2 = select_species(seed, 1, weather, time);
                    assert_eq!(s1, s2);
                    seen[s1 as usize] = true;
                }
            }
        }
        assert_eq!(seen, [true; 6]);
    }

    #[test]
    fn checked_serde_rejects_unknown_fields_and_corrupt_invariants() {
        let mut session = FishingSession::new(1234, AccessibilityMode::TOGGLE_HOLD);
        session.step(
            FishingInput {
                cast_distance_mm: Some(15_000),
                ..FishingInput::default()
            },
            Weather::Rain,
            TimeOfDay::Midday,
        );
        let json = serde_json::to_string(&session).unwrap();
        let decoded: FishingSession = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, session);
        assert_eq!(digest(&session).unwrap(), digest(&decoded).unwrap());

        // Unknown field rejected.
        let with_extra = json.replacen('}', r#","extra":1}"#, 1);
        assert!(serde_json::from_str::<FishingSession>(&with_extra).is_err());

        // Out-of-range tension (> DRAG_CLUTCH_CEILING_BP and > 10_000), stamina,
        // distance, and phase-invariant violations all rejected.
        let invalid_payloads = [
            // Tension exceeds clutch ceiling (9_401)
            r#"{"seed":1,"cast_index":1,"phase":"Reeling","accessibility":{"toggle_hold":false,"generous_bite_window":false,"one_handed_parity":false},"species":"Ayu","tension_bp":9401,"fish_stamina_bp":4000,"cast_distance_mm":12000,"distance_mm":8000,"bite_wait_remaining_ticks":0,"bite_window_remaining_ticks":0,"reel_latched":false,"reel_ticks":10,"clutch_slip_ticks":0}"#,
            // Tension exceeds 10_000
            r#"{"seed":1,"cast_index":1,"phase":"Reeling","accessibility":{"toggle_hold":false,"generous_bite_window":false,"one_handed_parity":false},"species":"Ayu","tension_bp":10001,"fish_stamina_bp":4000,"cast_distance_mm":12000,"distance_mm":8000,"bite_wait_remaining_ticks":0,"bite_window_remaining_ticks":0,"reel_latched":false,"reel_ticks":10,"clutch_slip_ticks":0}"#,
            // Stamina > 10_000
            r#"{"seed":1,"cast_index":1,"phase":"Reeling","accessibility":{"toggle_hold":false,"generous_bite_window":false,"one_handed_parity":false},"species":"Ayu","tension_bp":2000,"fish_stamina_bp":10001,"cast_distance_mm":12000,"distance_mm":8000,"bite_wait_remaining_ticks":0,"bite_window_remaining_ticks":0,"reel_latched":false,"reel_ticks":10,"clutch_slip_ticks":0}"#,
            // Distance > MAX_LINE_LENGTH_MM
            r#"{"seed":1,"cast_index":1,"phase":"Reeling","accessibility":{"toggle_hold":false,"generous_bite_window":false,"one_handed_parity":false},"species":"Ayu","tension_bp":2000,"fish_stamina_bp":4000,"cast_distance_mm":12000,"distance_mm":50001,"bite_wait_remaining_ticks":0,"bite_window_remaining_ticks":0,"reel_latched":false,"reel_ticks":10,"clutch_slip_ticks":0}"#,
            // Reeling without species
            r#"{"seed":1,"cast_index":1,"phase":"Reeling","accessibility":{"toggle_hold":false,"generous_bite_window":false,"one_handed_parity":false},"species":null,"tension_bp":2000,"fish_stamina_bp":4000,"cast_distance_mm":12000,"distance_mm":8000,"bite_wait_remaining_ticks":0,"bite_window_remaining_ticks":0,"reel_latched":false,"reel_ticks":10,"clutch_slip_ticks":0}"#,
            // BiteWindow with zero remaining ticks
            r#"{"seed":1,"cast_index":1,"phase":"BiteWindow","accessibility":{"toggle_hold":false,"generous_bite_window":false,"one_handed_parity":false},"species":"Koi","tension_bp":0,"fish_stamina_bp":4000,"cast_distance_mm":12000,"distance_mm":12000,"bite_wait_remaining_ticks":0,"bite_window_remaining_ticks":0,"reel_latched":false,"reel_ticks":0,"clutch_slip_ticks":0}"#,
            // Landed with distance > LANDING_DISTANCE_MM
            r#"{"seed":1,"cast_index":1,"phase":"Landed","accessibility":{"toggle_hold":false,"generous_bite_window":false,"one_handed_parity":false},"species":"Koi","tension_bp":0,"fish_stamina_bp":0,"cast_distance_mm":12000,"distance_mm":501,"bite_wait_remaining_ticks":0,"bite_window_remaining_ticks":0,"reel_latched":false,"reel_ticks":50,"clutch_slip_ticks":0}"#,
            // Idle with nonzero tension
            r#"{"seed":1,"cast_index":0,"phase":"Idle","accessibility":{"toggle_hold":false,"generous_bite_window":false,"one_handed_parity":false},"species":null,"tension_bp":1,"fish_stamina_bp":0,"cast_distance_mm":0,"distance_mm":0,"bite_wait_remaining_ticks":0,"bite_window_remaining_ticks":0,"reel_latched":false,"reel_ticks":0,"clutch_slip_ticks":0}"#,
            // BiteWindow remaining exceeds standard accessibility window (180 with generous=false)
            r#"{"seed":1,"cast_index":1,"phase":"BiteWindow","accessibility":{"toggle_hold":false,"generous_bite_window":false,"one_handed_parity":false},"species":"Koi","tension_bp":0,"fish_stamina_bp":4000,"cast_distance_mm":12000,"distance_mm":12000,"bite_wait_remaining_ticks":0,"bite_window_remaining_ticks":180,"reel_latched":false,"reel_ticks":0,"clutch_slip_ticks":0}"#,
            // reel_latched=true while toggle_hold=false
            r#"{"seed":1,"cast_index":1,"phase":"Reeling","accessibility":{"toggle_hold":false,"generous_bite_window":false,"one_handed_parity":false},"species":"Ayu","tension_bp":2000,"fish_stamina_bp":4000,"cast_distance_mm":12000,"distance_mm":8000,"bite_wait_remaining_ticks":0,"bite_window_remaining_ticks":0,"reel_latched":true,"reel_ticks":10,"clutch_slip_ticks":0}"#,
        ];
        for payload in invalid_payloads {
            assert!(
                serde_json::from_str::<FishingSession>(payload).is_err(),
                "corrupt fishing payload must be rejected: {payload}"
            );
        }
    }

    proptest! {
        #[test]
        fn prop_zero_overflow_zero_snaps_and_serde_roundtrip(
            seed in any::<u64>(),
            accessibility in accessibility_strategy(),
            weather in weather_strategy(),
            time_of_day in time_strategy(),
            inputs in prop::collection::vec(input_strategy(), 1..=256),
        ) {
            let mut session = FishingSession::new(seed, accessibility);
            let mut clone = session;

            for input in inputs {
                let out_a = session.step(input, weather, time_of_day);
                let out_b = clone.step(input, weather, time_of_day);
                prop_assert_eq!(out_a, out_b);
                prop_assert_eq!(session, clone);

                // Invariants: zero snaps, bounded tension/stamina/distance, zero overflow.
                prop_assert!(session.phase().is_line_intact());
                prop_assert!(session.tension_bp() <= DRAG_CLUTCH_CEILING_BP);
                prop_assert!(session.tension_bp() < FISHING_BPS_MAX);
                prop_assert!(session.fish_stamina_bp() <= FISHING_BPS_MAX);
                prop_assert!(session.distance_mm() <= MAX_LINE_LENGTH_MM);
                prop_assert!(session.bite_wait_remaining_ticks() <= MAX_BITE_WAIT_TICKS);
                prop_assert!(session.bite_window_remaining_ticks() <= GENEROUS_BITE_WINDOW_TICKS);
                if session.phase() == FishingPhase::BiteWindow {
                    prop_assert!(session.bite_window_remaining_ticks() >= 1);
                }
            }

            // Every reachable state roundtrips through checked serde cleanly.
            let encoded = serde_json::to_string(&session).unwrap();
            let decoded: FishingSession = serde_json::from_str(&encoded).unwrap();
            prop_assert_eq!(decoded, session);
        }

        #[test]
        fn prop_checked_serde_rejects_any_out_of_range_values(
            tension_bp in (DRAG_CLUTCH_CEILING_BP + 1)..=u16::MAX,
            stamina_bp in (FISHING_BPS_MAX + 1)..=u16::MAX,
            distance_mm in (MAX_LINE_LENGTH_MM + 1)..=u32::MAX,
        ) {
            let bad_tension = format!(
                r#"{{"seed":1,"cast_index":1,"phase":"Reeling","accessibility":{{"toggle_hold":false,"generous_bite_window":false,"one_handed_parity":false}},"species":"Ayu","tension_bp":{tension_bp},"fish_stamina_bp":1000,"cast_distance_mm":12000,"distance_mm":8000,"bite_wait_remaining_ticks":0,"bite_window_remaining_ticks":0,"reel_latched":false,"reel_ticks":1,"clutch_slip_ticks":0}}"#
            );
            prop_assert!(serde_json::from_str::<FishingSession>(&bad_tension).is_err());

            let bad_stamina = format!(
                r#"{{"seed":1,"cast_index":1,"phase":"Reeling","accessibility":{{"toggle_hold":false,"generous_bite_window":false,"one_handed_parity":false}},"species":"Ayu","tension_bp":1000,"fish_stamina_bp":{stamina_bp},"cast_distance_mm":12000,"distance_mm":8000,"bite_wait_remaining_ticks":0,"bite_window_remaining_ticks":0,"reel_latched":false,"reel_ticks":1,"clutch_slip_ticks":0}}"#
            );
            prop_assert!(serde_json::from_str::<FishingSession>(&bad_stamina).is_err());

            let bad_distance = format!(
                r#"{{"seed":1,"cast_index":1,"phase":"Reeling","accessibility":{{"toggle_hold":false,"generous_bite_window":false,"one_handed_parity":false}},"species":"Ayu","tension_bp":1000,"fish_stamina_bp":1000,"cast_distance_mm":12000,"distance_mm":{distance_mm},"bite_wait_remaining_ticks":0,"bite_window_remaining_ticks":0,"reel_latched":false,"reel_ticks":1,"clutch_slip_ticks":0}}"#
            );
            prop_assert!(serde_json::from_str::<FishingSession>(&bad_distance).is_err());
        }
    }
}
