//! Ethological wildlife PvE state machine, Ydenberg–Dill economic Flight
//! Initiation Distance (FID), and bounded group-alarm propagation.
//!
//! All coordinates, distances, thresholds, and durations use deterministic
//! integer arithmetic (zero floats, zero wall clocks, zero `HashMap` iteration
//! order, and zero steady-state heap allocations in [`WildlifePack::step`]).
//!
//! Undisturbed (`Calm`) wildlife holds default state and serializes with a
//! `0 B` persistent delta when omitted via `skip_serializing_if = "WildlifeStateDelta::is_default"`
//! or pruned by [`WildlifePack::to_snapshot`].

use crate::{PositionMm, TICKS_PER_SECOND};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Schema version for standalone [`WildlifeSnapshot`] payloads.
pub const PVE_SCHEMA: u32 = 1;
/// Basis-point denominator (`10_000` == 100%).
pub const BPS_SCALE: i64 = 10_000;
/// Maximum threat rating accepted by [`fid_mm`].
pub const MAX_THREAT_LEVEL: u16 = 10_000;
/// Maximum resource value in basis points accepted by [`fid_mm`].
pub const MAX_RESOURCE_VALUE_BP: u16 = 10_000;
/// Fixed upper bound on threats tracked per perception tick (zero heap growth).
pub const MAX_PERCEIVED_ACTORS: usize = 8;
/// Fixed upper bound on members in one wildlife pack (zero heap growth).
pub const MAX_PACK_SIZE: usize = 8;

/// Baseline economic Flight Initiation Distance in millimetres (4.0 m).
pub const DEFAULT_BASE_FID_MM: i64 = 4_000;
/// Lower clamp for economic Flight Initiation Distance in millimetres (1.5 m).
pub const DEFAULT_MIN_FID_MM: i64 = 1_500;
/// Upper clamp for economic Flight Initiation Distance in millimetres (24.0 m).
pub const DEFAULT_MAX_FID_MM: i64 = 24_000;
/// Maximum threat contribution added to base FID in millimetres (12.0 m).
const MAX_THREAT_FID_ADD_MM: i128 = 12_000;
/// Maximum opportunity-cost discount applied for rich resources (45% = 4,500 bp).
const MAX_RESOURCE_DISCOUNT_BP: i128 = 4_500;

/// Default group-alarm propagation radius in millimetres (12.0 m).
pub const DEFAULT_ALARM_RADIUS_MM: i64 = 12_000;
/// Default hysteresis buffer past FID required before calming, in mm (2.0 m).
pub const DEFAULT_CALM_HYSTERESIS_MM: i64 = 2_000;
/// Default sanctuary buffer distance wildlife will not charge into, in mm (6.0 m).
pub const DEFAULT_SANCTUARY_BUFFER_MM: i64 = 6_000;
/// Default charge-trigger distance during `Warning` telegraph, in mm (5.0 m).
pub const DEFAULT_CHARGE_TRIGGER_MM: i64 = 5_000;
/// Default resource value threshold (bp) above which territorial wildlife warns instead of fleeing.
pub const DEFAULT_DEFENSIVE_RESOURCE_BP: u16 = 5_000;
/// Threat ceiling (bp) above which even territorial wildlife chooses `Flee` over `Charge`.
pub const DEFAULT_OVERWHELM_THREAT_LEVEL: u16 = 8_500;
/// Alarm threat attenuation in basis points (`6_000` == 60% inherited threat).
pub const ALARM_THREAT_ATTENUATION_BP: u16 = 6_000;

/// Phase 1 intention-movement duration (`Alert` before `Warning`), in 60 Hz ticks (0.5 s).
pub const ALERT_TO_WARNING_TICKS: u16 = (TICKS_PER_SECOND / 2) as u16;
/// Phase 2 intention-movement telegraph duration (`Warning` before `Charge`), in 60 Hz ticks (0.6 s).
pub const WARNING_TELEGRAPH_TICKS: u16 = ((TICKS_PER_SECOND * 3) / 5) as u16;
/// Active charge burst duration, in 60 Hz ticks (0.4 s).
pub const CHARGE_DURATION_TICKS: u16 = ((TICKS_PER_SECOND * 2) / 5) as u16;
/// Post-charge recovery duration, in 60 Hz ticks (0.75 s).
pub const RECOVER_DURATION_TICKS: u16 = ((TICKS_PER_SECOND * 3) / 4) as u16;
/// Minimum flee duration before calming, in 60 Hz ticks (1.5 s).
pub const FLEE_COOLDOWN_TICKS: u16 = ((TICKS_PER_SECOND * 3) / 2) as u16;
/// Undisturbed ticks in `Alert` before returning to `Calm` (2.0 s).
pub const CALM_DECAY_TICKS: u16 = (TICKS_PER_SECOND * 2) as u16;

/// Default horizontal speed during `Flee` in millimetres per 60 Hz tick (3.6 m/s).
pub const DEFAULT_FLEE_SPEED_MM_PER_TICK: i16 = 60;
/// Default horizontal speed during `Charge` in millimetres per 60 Hz tick (4.2 m/s).
pub const DEFAULT_CHARGE_SPEED_MM_PER_TICK: i16 = 70;
/// Default horizontal speed during `Recover` in millimetres per 60 Hz tick (2.1 m/s).
pub const DEFAULT_RECOVER_SPEED_MM_PER_TICK: i16 = 35;

const fn default_flee_speed_mm_per_tick() -> i16 {
    DEFAULT_FLEE_SPEED_MM_PER_TICK
}

const fn default_charge_speed_mm_per_tick() -> i16 {
    DEFAULT_CHARGE_SPEED_MM_PER_TICK
}

const fn default_recover_speed_mm_per_tick() -> i16 {
    DEFAULT_RECOVER_SPEED_MM_PER_TICK
}

/// Deterministic wildlife species archetype derived from biome and slot index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum WildSpecies {
    Deer,
    Hare,
    Heron,
    Boar,
    Stag,
    Wolf,
}

/// Read-only hydrated snapshot of one spawned wildlife creature in a region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WildlifeInstance {
    pub id: u32,
    pub species: WildSpecies,
    pub position: PositionMm,
    pub home_xz: [i32; 2],
    pub refuge_xz: [i32; 2],
    pub member: WildlifeMember,
}

/// Two-phase intention-movement wildlife state machine.
///
/// Every offensive [`WildlifeState::Charge`] is strictly preceded by
/// Phase 1 ([`WildlifeState::Alert`]) and Phase 2 ([`WildlifeState::Warning`])
/// intention-movement telegraphs, and followed by [`WildlifeState::Recover`].
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum WildlifeState {
    #[default]
    Calm,
    Alert,
    Warning,
    Flee,
    Charge,
    Recover,
}

/// Morton acoustic polarity cue derived from the current wildlife state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AcousticCue {
    #[default]
    Silent,
    /// Low-level orientation rustle during Phase 1 (`Alert`).
    AlertRustle,
    /// Low-frequency (85–210 Hz) threat growl during Phase 2 (`Warning`).
    WarningGrowl,
    /// Mid-high frequency snap on committed `Charge` release.
    ChargeSnap,
    /// Pack-wide vocal alarm broadcast during `Flee` or group escalation.
    AlarmCall,
}

/// Authoritative species tuning parameters, in integer millimetres, ticks, and basis points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WildlifeProfile {
    pub defensive_resource_bp: u16,
    pub overwhelm_threat_level: u16,
    pub alarm_radius_mm: i64,
    pub calm_hysteresis_mm: i64,
    pub charge_trigger_mm: i64,
    pub alert_to_warning_ticks: u16,
    pub warning_telegraph_ticks: u16,
    pub charge_duration_ticks: u16,
    pub recover_duration_ticks: u16,
    pub flee_cooldown_ticks: u16,
    pub calm_decay_ticks: u16,
    #[serde(default = "default_flee_speed_mm_per_tick")]
    pub flee_speed_mm_per_tick: i16,
    #[serde(default = "default_charge_speed_mm_per_tick")]
    pub charge_speed_mm_per_tick: i16,
    #[serde(default = "default_recover_speed_mm_per_tick")]
    pub recover_speed_mm_per_tick: i16,
}

impl WildlifeProfile {
    /// Per-profile integer horizontal movement speed (mm/tick) for `state`.
    pub const fn speed_mm_per_tick(&self, state: WildlifeState) -> i16 {
        match state {
            WildlifeState::Flee => self.flee_speed_mm_per_tick,
            WildlifeState::Charge => self.charge_speed_mm_per_tick,
            WildlifeState::Recover => self.recover_speed_mm_per_tick,
            WildlifeState::Calm | WildlifeState::Alert | WildlifeState::Warning => 0,
        }
    }
}

impl Default for WildlifeProfile {
    fn default() -> Self {
        Self {
            defensive_resource_bp: DEFAULT_DEFENSIVE_RESOURCE_BP,
            overwhelm_threat_level: DEFAULT_OVERWHELM_THREAT_LEVEL,
            alarm_radius_mm: DEFAULT_ALARM_RADIUS_MM,
            calm_hysteresis_mm: DEFAULT_CALM_HYSTERESIS_MM,
            charge_trigger_mm: DEFAULT_CHARGE_TRIGGER_MM,
            alert_to_warning_ticks: ALERT_TO_WARNING_TICKS,
            warning_telegraph_ticks: WARNING_TELEGRAPH_TICKS,
            charge_duration_ticks: CHARGE_DURATION_TICKS,
            recover_duration_ticks: RECOVER_DURATION_TICKS,
            flee_cooldown_ticks: FLEE_COOLDOWN_TICKS,
            calm_decay_ticks: CALM_DECAY_TICKS,
            flee_speed_mm_per_tick: DEFAULT_FLEE_SPEED_MM_PER_TICK,
            charge_speed_mm_per_tick: DEFAULT_CHARGE_SPEED_MM_PER_TICK,
            recover_speed_mm_per_tick: DEFAULT_RECOVER_SPEED_MM_PER_TICK,
        }
    }
}

/// Computes the Ydenberg–Dill economic Flight Initiation Distance (FID) in
/// integer millimetres.
///
/// Monotonicity invariants:
/// - Higher `threat_level` (`0..=10_000`) monotonically increases (or holds) FID.
/// - Greater `refuge_dist_mm` (farther from refuge) monotonically increases (or holds) FID;
///   a closer refuge allows the animal to wait longer before fleeing.
/// - Higher `resource_value_bp` (`0..=10_000` bp) monotonically decreases (or holds) FID
///   because abandoning a richer patch carries higher opportunity cost.
///
/// Never overflows for any `u16` or `i64` inputs; result is clamped to
/// `[DEFAULT_MIN_FID_MM, DEFAULT_MAX_FID_MM]`.
pub fn fid_mm(threat_level: u16, refuge_dist_mm: i64, resource_value_bp: u16) -> i64 {
    let threat = i128::from(threat_level.min(MAX_THREAT_LEVEL));
    let refuge = i128::from(refuge_dist_mm.clamp(0, DEFAULT_MAX_FID_MM));
    let resource = i128::from(resource_value_bp.min(MAX_RESOURCE_VALUE_BP));
    let scale = i128::from(BPS_SCALE);

    let base = i128::from(DEFAULT_BASE_FID_MM);
    let threat_add = (threat * MAX_THREAT_FID_ADD_MM) / scale;
    let refuge_add = refuge / 2;
    let gross_fid = base + threat_add + refuge_add;

    let discount_bp = (resource * MAX_RESOURCE_DISCOUNT_BP) / scale;
    let net_fid = (gross_fid * (scale - discount_bp)) / scale;

    net_fid.clamp(
        i128::from(DEFAULT_MIN_FID_MM),
        i128::from(DEFAULT_MAX_FID_MM),
    ) as i64
}

fn is_calm(state: &WildlifeState) -> bool {
    *state == WildlifeState::Calm
}

fn is_zero_u16(value: &u16) -> bool {
    *value == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Validation error returned when deserializing a malformed
/// [`WildlifeStateDelta`] or restoring an incompatible [`WildlifeSnapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WildlifeDeltaError {
    CalmMustBeDefault,
    ZeroPhaseTicks,
    MissingTargetActor,
    NonZeroCalmTicks,
    ThreatOutOfRange {
        threat_level: u16,
    },
    InvalidAlarmFlag {
        state: WildlifeState,
        alarm_active: bool,
    },
    PhaseTicksExceedProfile {
        state: WildlifeState,
        phase_ticks: u16,
        max_ticks: u16,
    },
    CalmTicksExceedProfile {
        calm_ticks: u16,
        max_ticks: u16,
    },
    DefensiveStateDisallowed {
        state: WildlifeState,
        resource_value_bp: u16,
        required_bp: u16,
    },
    OverwhelmedInDefensiveState {
        state: WildlifeState,
        threat_level: u16,
        overwhelm_threat_level: u16,
    },
}

impl std::fmt::Display for WildlifeDeltaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::CalmMustBeDefault => {
                write!(f, "Calm wildlife delta must have all default fields")
            }
            Self::ZeroPhaseTicks => {
                write!(f, "non-Calm wildlife delta must have phase_ticks >= 1")
            }
            Self::MissingTargetActor => {
                write!(f, "non-Calm wildlife delta must specify target_actor")
            }
            Self::NonZeroCalmTicks => {
                write!(f, "calm_ticks must be 0 outside Calm/Alert states")
            }
            Self::ThreatOutOfRange { threat_level } => write!(
                f,
                "wildlife delta threat_level {} exceeds MAX_THREAT_LEVEL ({})",
                threat_level, MAX_THREAT_LEVEL
            ),
            Self::InvalidAlarmFlag {
                state,
                alarm_active,
            } => write!(
                f,
                "wildlife delta state {:?} cannot have alarm_active = {}",
                state, alarm_active
            ),
            Self::PhaseTicksExceedProfile {
                state,
                phase_ticks,
                max_ticks,
            } => write!(
                f,
                "wildlife delta {:?} phase_ticks {} exceeds profile bound {}",
                state, phase_ticks, max_ticks
            ),
            Self::CalmTicksExceedProfile {
                calm_ticks,
                max_ticks,
            } => write!(
                f,
                "wildlife delta Alert calm_ticks {} exceeds profile bound {}",
                calm_ticks, max_ticks
            ),
            Self::DefensiveStateDisallowed {
                state,
                resource_value_bp,
                required_bp,
            } => write!(
                f,
                "wildlife delta state {:?} requires resource_value_bp >= {}, got {}",
                state, required_bp, resource_value_bp
            ),
            Self::OverwhelmedInDefensiveState {
                state,
                threat_level,
                overwhelm_threat_level,
            } => write!(
                f,
                "wildlife delta state {:?} has threat_level {} exceeding overwhelm_threat_level {}",
                state, threat_level, overwhelm_threat_level
            ),
        }
    }
}

impl std::error::Error for WildlifeDeltaError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWildlifeStateDelta {
    #[serde(default)]
    state: WildlifeState,
    #[serde(default)]
    phase_ticks: u16,
    #[serde(default)]
    calm_ticks: u16,
    #[serde(default)]
    threat_level: u16,
    #[serde(default)]
    target_actor: Option<u32>,
    #[serde(default)]
    alarm_active: bool,
}

/// Persistent runtime delta for one wildlife entity.
///
/// When a creature is undisturbed (`Calm`), all fields are at their default
/// values so [`WildlifeStateDelta::is_default`] returns `true` and serializers
/// using `#[serde(default, skip_serializing_if = "WildlifeStateDelta::is_default")]`
/// emit `0 B` of persistent state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawWildlifeStateDelta")]
pub struct WildlifeStateDelta {
    #[serde(skip_serializing_if = "is_calm")]
    pub state: WildlifeState,
    #[serde(skip_serializing_if = "is_zero_u16")]
    pub phase_ticks: u16,
    #[serde(skip_serializing_if = "is_zero_u16")]
    pub calm_ticks: u16,
    #[serde(skip_serializing_if = "is_zero_u16")]
    pub threat_level: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_actor: Option<u32>,
    #[serde(skip_serializing_if = "is_false")]
    pub alarm_active: bool,
}

impl TryFrom<RawWildlifeStateDelta> for WildlifeStateDelta {
    type Error = WildlifeDeltaError;

    fn try_from(raw: RawWildlifeStateDelta) -> Result<Self, Self::Error> {
        let delta = Self {
            state: raw.state,
            phase_ticks: raw.phase_ticks,
            calm_ticks: raw.calm_ticks,
            threat_level: raw.threat_level,
            target_actor: raw.target_actor,
            alarm_active: raw.alarm_active,
        };
        delta.validate()?;
        Ok(delta)
    }
}

impl WildlifeStateDelta {
    /// Validates state-intrinsic invariants independent of species profile.
    pub const fn validate(&self) -> Result<(), WildlifeDeltaError> {
        if matches!(self.state, WildlifeState::Calm) {
            return if self.is_default() {
                Ok(())
            } else {
                Err(WildlifeDeltaError::CalmMustBeDefault)
            };
        }
        if self.phase_ticks == 0 {
            return Err(WildlifeDeltaError::ZeroPhaseTicks);
        }
        if self.target_actor.is_none() {
            return Err(WildlifeDeltaError::MissingTargetActor);
        }
        if self.threat_level > MAX_THREAT_LEVEL {
            return Err(WildlifeDeltaError::ThreatOutOfRange {
                threat_level: self.threat_level,
            });
        }
        match self.state {
            WildlifeState::Calm => Ok(()),
            WildlifeState::Alert => Ok(()),
            WildlifeState::Warning | WildlifeState::Charge => {
                if self.calm_ticks != 0 {
                    return Err(WildlifeDeltaError::NonZeroCalmTicks);
                }
                if !self.alarm_active {
                    return Err(WildlifeDeltaError::InvalidAlarmFlag {
                        state: self.state,
                        alarm_active: self.alarm_active,
                    });
                }
                Ok(())
            }
            WildlifeState::Recover => {
                if self.calm_ticks != 0 {
                    return Err(WildlifeDeltaError::NonZeroCalmTicks);
                }
                if self.alarm_active {
                    return Err(WildlifeDeltaError::InvalidAlarmFlag {
                        state: self.state,
                        alarm_active: self.alarm_active,
                    });
                }
                Ok(())
            }
            WildlifeState::Flee => {
                if self.calm_ticks != 0 {
                    return Err(WildlifeDeltaError::NonZeroCalmTicks);
                }
                Ok(())
            }
        }
    }

    /// Validates both state-intrinsic and species-profile invariants for a
    /// specific [`WildlifeMember`] before installing this delta.
    pub const fn validate_for_member(
        &self,
        member: &WildlifeMember,
    ) -> Result<(), WildlifeDeltaError> {
        if let Err(err) = self.validate() {
            return Err(err);
        }
        let profile = member.profile;
        match self.state {
            WildlifeState::Calm => Ok(()),
            WildlifeState::Alert => {
                let max_phase = if profile.alert_to_warning_ticks <= 1 {
                    1
                } else {
                    profile.alert_to_warning_ticks - 1
                };
                if self.phase_ticks > max_phase {
                    return Err(WildlifeDeltaError::PhaseTicksExceedProfile {
                        state: self.state,
                        phase_ticks: self.phase_ticks,
                        max_ticks: max_phase,
                    });
                }
                let max_calm = if profile.calm_decay_ticks <= 1 {
                    1
                } else {
                    profile.calm_decay_ticks - 1
                };
                if self.calm_ticks > max_calm {
                    return Err(WildlifeDeltaError::CalmTicksExceedProfile {
                        calm_ticks: self.calm_ticks,
                        max_ticks: max_calm,
                    });
                }
                Ok(())
            }
            WildlifeState::Warning | WildlifeState::Charge | WildlifeState::Recover => {
                if member.resource_value_bp < profile.defensive_resource_bp {
                    return Err(WildlifeDeltaError::DefensiveStateDisallowed {
                        state: self.state,
                        resource_value_bp: member.resource_value_bp,
                        required_bp: profile.defensive_resource_bp,
                    });
                }
                if self.threat_level > profile.overwhelm_threat_level {
                    return Err(WildlifeDeltaError::OverwhelmedInDefensiveState {
                        state: self.state,
                        threat_level: self.threat_level,
                        overwhelm_threat_level: profile.overwhelm_threat_level,
                    });
                }
                let raw_limit = match self.state {
                    WildlifeState::Warning => profile.warning_telegraph_ticks,
                    WildlifeState::Charge => profile.charge_duration_ticks,
                    WildlifeState::Recover => profile.recover_duration_ticks,
                    _ => 1,
                };
                let max_phase = if raw_limit == 0 { 1 } else { raw_limit };
                if self.phase_ticks > max_phase {
                    return Err(WildlifeDeltaError::PhaseTicksExceedProfile {
                        state: self.state,
                        phase_ticks: self.phase_ticks,
                        max_ticks: max_phase,
                    });
                }
                Ok(())
            }
            WildlifeState::Flee => {
                let max_phase = if profile.flee_cooldown_ticks == 0 {
                    1
                } else {
                    profile.flee_cooldown_ticks
                };
                if self.phase_ticks > max_phase {
                    return Err(WildlifeDeltaError::PhaseTicksExceedProfile {
                        state: self.state,
                        phase_ticks: self.phase_ticks,
                        max_ticks: max_phase,
                    });
                }
                Ok(())
            }
        }
    }

    /// Returns `true` when the creature is undisturbed and needs `0 B` of
    /// persistent delta storage.
    pub const fn is_default(&self) -> bool {
        matches!(self.state, WildlifeState::Calm)
            && self.phase_ticks == 0
            && self.calm_ticks == 0
            && self.threat_level == 0
            && self.target_actor.is_none()
            && !self.alarm_active
    }

    /// Resets back to undisturbed `Calm` state (`0 B` persistent delta).
    pub const fn reset_calm(&mut self) {
        *self = Self {
            state: WildlifeState::Calm,
            phase_ticks: 0,
            calm_ticks: 0,
            threat_level: 0,
            target_actor: None,
            alarm_active: false,
        };
    }

    /// Returns the Morton acoustic cue corresponding to the current state.
    pub const fn acoustic_cue(&self) -> AcousticCue {
        match self.state {
            WildlifeState::Calm | WildlifeState::Recover => AcousticCue::Silent,
            WildlifeState::Alert => AcousticCue::AlertRustle,
            WildlifeState::Warning => AcousticCue::WarningGrowl,
            WildlifeState::Charge => AcousticCue::ChargeSnap,
            WildlifeState::Flee => AcousticCue::AlarmCall,
        }
    }
}

/// One perceived actor/threat sample in integer millimetres.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PerceivedThreat {
    pub actor_id: u32,
    pub pos_mm: [i64; 2],
    pub threat_level: u16,
    pub in_sanctuary: bool,
}

/// Fixed-capacity perception window for one simulation tick (zero heap allocation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PerceptionWindow {
    entries: [PerceivedThreat; MAX_PERCEIVED_ACTORS],
    len: u8,
}

impl Default for PerceptionWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl PerceptionWindow {
    pub const fn new() -> Self {
        Self {
            entries: [PerceivedThreat {
                actor_id: 0,
                pos_mm: [0, 0],
                threat_level: 0,
                in_sanctuary: false,
            }; MAX_PERCEIVED_ACTORS],
            len: 0,
        }
    }

    pub const fn len(&self) -> usize {
        self.len as usize
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn as_slice(&self) -> &[PerceivedThreat] {
        &self.entries[..self.len as usize]
    }

    /// Inserts a threat sample into the bounded window. If full, replaces the
    /// lowest-priority entry (lowest `threat_level`, breaking ties by highest
    /// `actor_id`) deterministically without allocating.
    pub fn push(&mut self, threat: PerceivedThreat) {
        let count = self.len as usize;
        if count < MAX_PERCEIVED_ACTORS {
            self.entries[count] = threat;
            self.len += 1;
            return;
        }
        let mut worst_idx = 0;
        let mut i = 1;
        while i < MAX_PERCEIVED_ACTORS {
            let cur = self.entries[i];
            let worst = self.entries[worst_idx];
            if (cur.threat_level, std::cmp::Reverse(cur.actor_id))
                < (worst.threat_level, std::cmp::Reverse(worst.actor_id))
            {
                worst_idx = i;
            }
            i += 1;
        }
        let worst = self.entries[worst_idx];
        if (threat.threat_level, std::cmp::Reverse(threat.actor_id))
            > (worst.threat_level, std::cmp::Reverse(worst.actor_id))
        {
            self.entries[worst_idx] = threat;
        }
    }

    /// Inserts `threat` ranked by distance to `origin`. If full, the farthest
    /// entry (ties: highest `actor_id`) gives way. The `committed` actor is
    /// never displaced, whatever its distance.
    fn push_nearest(&mut self, origin: [i64; 2], committed: Option<u32>, threat: PerceivedThreat) {
        let rank = |t: &PerceivedThreat| {
            (
                Some(t.actor_id) != committed,
                distance_mm(origin, t.pos_mm),
                t.actor_id,
            )
        };
        let count = self.len as usize;
        if count < MAX_PERCEIVED_ACTORS {
            self.entries[count] = threat;
            self.len += 1;
            return;
        }
        if let Some(farthest) = self.entries.iter_mut().max_by_key(|t| rank(t))
            && rank(&threat) < rank(farthest)
        {
            *farthest = threat;
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWildlifeMember {
    id: u32,
    pos_mm: [i64; 2],
    refuge_mm: [i64; 2],
    resource_value_bp: u16,
    profile: WildlifeProfile,
    #[serde(default)]
    delta: WildlifeStateDelta,
}

/// Deterministic wildlife entity configuration plus mutable runtime delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawWildlifeMember")]
pub struct WildlifeMember {
    pub id: u32,
    pub pos_mm: [i64; 2],
    pub refuge_mm: [i64; 2],
    pub resource_value_bp: u16,
    pub profile: WildlifeProfile,
    #[serde(skip_serializing_if = "WildlifeStateDelta::is_default")]
    pub delta: WildlifeStateDelta,
}

impl TryFrom<RawWildlifeMember> for WildlifeMember {
    type Error = WildlifeDeltaError;

    fn try_from(raw: RawWildlifeMember) -> Result<Self, Self::Error> {
        let member = Self {
            id: raw.id,
            pos_mm: raw.pos_mm,
            refuge_mm: raw.refuge_mm,
            resource_value_bp: raw.resource_value_bp,
            profile: raw.profile,
            delta: raw.delta,
        };
        member.delta.validate_for_member(&member)?;
        Ok(member)
    }
}

impl WildlifeMember {
    pub const fn new(
        id: u32,
        pos_mm: [i64; 2],
        refuge_mm: [i64; 2],
        resource_value_bp: u16,
        profile: WildlifeProfile,
    ) -> Self {
        Self {
            id,
            pos_mm,
            refuge_mm,
            resource_value_bp,
            profile,
            delta: WildlifeStateDelta {
                state: WildlifeState::Calm,
                phase_ticks: 0,
                calm_ticks: 0,
                threat_level: 0,
                target_actor: None,
                alarm_active: false,
            },
        }
    }

    /// Distance from this creature's current position to its refuge, in mm.
    pub fn refuge_dist_mm(&self) -> i64 {
        distance_mm(self.pos_mm, self.refuge_mm)
    }

    /// Offers one actor to this member's own `window`, which keeps the nearest
    /// actors outside sanctuary. An actor inside sanctuary is no threat and is
    /// left out, unless this member is charging it: the charge has to see its
    /// target reach safety to abort. Never allocates.
    pub fn perceive(&self, window: &mut PerceptionWindow, threat: PerceivedThreat) {
        let committed = match self.delta.state {
            WildlifeState::Charge => self.delta.target_actor,
            _ => None,
        };
        if !threat.in_sanctuary || committed == Some(threat.actor_id) {
            window.push_nearest(self.pos_mm, committed, threat);
        }
    }

    /// Advances one wildlife member by a single fixed tick against `perception`.
    /// Never allocates.
    pub fn step(&mut self, perception: &PerceptionWindow) {
        let best = self.select_primary_threat(perception);
        let profile = self.profile;

        match self.delta.state {
            WildlifeState::Calm => {
                if let Some((threat, dist_mm, fid)) = best
                    && !threat.in_sanctuary
                    && dist_mm <= fid
                {
                    self.delta.state = WildlifeState::Alert;
                    self.delta.phase_ticks = 1;
                    self.delta.calm_ticks = 0;
                    self.delta.threat_level = threat.threat_level.min(MAX_THREAT_LEVEL);
                    self.delta.target_actor = Some(threat.actor_id);
                    self.delta.alarm_active = false;
                }
            }
            WildlifeState::Alert => {
                match best {
                    Some((threat, dist_mm, fid)) if !threat.in_sanctuary && dist_mm <= fid => {
                        self.delta.phase_ticks = self.delta.phase_ticks.saturating_add(1);
                        self.delta.calm_ticks = 0;
                        self.delta.threat_level = threat.threat_level.min(MAX_THREAT_LEVEL);
                        self.delta.target_actor = Some(threat.actor_id);

                        let ready_to_escalate =
                            self.delta.phase_ticks >= profile.alert_to_warning_ticks.max(1);
                        if ready_to_escalate {
                            let defensive = self.resource_value_bp >= profile.defensive_resource_bp
                                && self.delta.threat_level <= profile.overwhelm_threat_level;
                            if defensive {
                                // Phase 2 intention-movement telegraph precedes every Charge.
                                self.delta.state = WildlifeState::Warning;
                                self.delta.phase_ticks = 1;
                                self.delta.alarm_active = true;
                            } else {
                                self.delta.state = WildlifeState::Flee;
                                self.delta.phase_ticks = 1;
                                self.delta.alarm_active = true;
                            }
                        }
                    }
                    Some((threat, dist_mm, fid))
                        if !threat.in_sanctuary
                            && dist_mm <= fid.saturating_add(profile.calm_hysteresis_mm) =>
                    {
                        // Inside hysteresis band: stay vigilant without escalating or decaying yet.
                        self.delta.calm_ticks = 0;
                        self.delta.target_actor = Some(threat.actor_id);
                    }
                    _ => {
                        self.delta.calm_ticks = self.delta.calm_ticks.saturating_add(1);
                        self.delta.alarm_active = false;
                        if self.delta.calm_ticks >= profile.calm_decay_ticks.max(1) {
                            self.delta.reset_calm();
                        }
                    }
                }
            }
            WildlifeState::Warning => {
                match best {
                    Some((threat, dist_mm, fid)) if !threat.in_sanctuary && dist_mm <= fid => {
                        self.delta.threat_level = threat.threat_level.min(MAX_THREAT_LEVEL);
                        // Count this tick as the replacement's first warning, even at the charge boundary.
                        if self.delta.target_actor != Some(threat.actor_id) {
                            self.delta.phase_ticks = 0;
                        }
                        self.delta.target_actor = Some(threat.actor_id);
                        self.delta.alarm_active = true;

                        if self.delta.threat_level > profile.overwhelm_threat_level {
                            self.delta.state = WildlifeState::Flee;
                            self.delta.phase_ticks = 1;
                            return;
                        }

                        if self.delta.phase_ticks >= profile.warning_telegraph_ticks.max(1) {
                            if dist_mm <= profile.charge_trigger_mm {
                                self.delta.state = WildlifeState::Charge;
                                self.delta.phase_ticks = 1;
                                self.delta.calm_ticks = 0;
                            } else {
                                // Hold warning posture at max telegraph while intruder lingers at range.
                                self.delta.phase_ticks = profile.warning_telegraph_ticks.max(1);
                            }
                        } else {
                            self.delta.phase_ticks = self.delta.phase_ticks.saturating_add(1);
                        }
                    }
                    _ => {
                        // Threat respected the warning telegraph and backed off or entered sanctuary.
                        self.delta.state = WildlifeState::Alert;
                        self.delta.phase_ticks = 1;
                        self.delta.calm_ticks = 1;
                        self.delta.alarm_active = false;
                    }
                }
            }
            WildlifeState::Charge => {
                let aborted_by_sanctuary = self.delta.target_actor.is_some_and(|target_id| {
                    perception
                        .as_slice()
                        .iter()
                        .any(|t| t.actor_id == target_id && t.in_sanctuary)
                });
                if aborted_by_sanctuary
                    || self.delta.phase_ticks >= profile.charge_duration_ticks.max(1)
                {
                    self.delta.state = WildlifeState::Recover;
                    self.delta.phase_ticks = 1;
                    self.delta.calm_ticks = 0;
                    self.delta.alarm_active = false;
                } else {
                    self.delta.phase_ticks = self.delta.phase_ticks.saturating_add(1);
                    self.delta.alarm_active = true;
                }
            }
            WildlifeState::Recover => {
                if self.delta.phase_ticks >= profile.recover_duration_ticks.max(1) {
                    match best {
                        Some((threat, dist_mm, fid))
                            if !threat.in_sanctuary
                                && dist_mm <= fid.saturating_add(profile.calm_hysteresis_mm) =>
                        {
                            self.delta.state = WildlifeState::Alert;
                            self.delta.phase_ticks = 1;
                            self.delta.calm_ticks = 0;
                            self.delta.threat_level = threat.threat_level.min(MAX_THREAT_LEVEL);
                            self.delta.target_actor = Some(threat.actor_id);
                            self.delta.alarm_active = false;
                        }
                        _ => {
                            self.delta.reset_calm();
                        }
                    }
                } else {
                    self.delta.phase_ticks = self.delta.phase_ticks.saturating_add(1);
                }
            }
            WildlifeState::Flee => {
                let still_threatened = best.is_some_and(|(threat, dist_mm, fid)| {
                    !threat.in_sanctuary
                        && dist_mm <= fid.saturating_add(profile.calm_hysteresis_mm)
                });
                if self.delta.phase_ticks >= profile.flee_cooldown_ticks.max(1) {
                    if still_threatened {
                        self.delta.state = WildlifeState::Alert;
                        self.delta.phase_ticks = 1;
                        self.delta.calm_ticks = 0;
                        self.delta.alarm_active = false;
                    } else {
                        self.delta.reset_calm();
                    }
                } else {
                    self.delta.phase_ticks = self.delta.phase_ticks.saturating_add(1);
                    self.delta.alarm_active = still_threatened;
                }
            }
        }
    }

    /// Applies an incoming pack alarm signal from a nearby member.
    /// Calm creatures transition into Phase 1 (`Alert`) and never skip directly to `Charge`.
    fn receive_alarm(&mut self, source_actor: Option<u32>, inherited_threat: u16) {
        let clamped_threat = inherited_threat.min(MAX_THREAT_LEVEL);
        match self.delta.state {
            WildlifeState::Calm => {
                self.delta.state = WildlifeState::Alert;
                self.delta.phase_ticks = 1;
                self.delta.calm_ticks = 0;
                self.delta.threat_level = clamped_threat;
                self.delta.target_actor = source_actor;
                self.delta.alarm_active = true;
            }
            WildlifeState::Alert => {
                self.delta.calm_ticks = 0;
                if clamped_threat > self.delta.threat_level {
                    self.delta.threat_level = clamped_threat;
                }
                if self.delta.target_actor.is_none() {
                    self.delta.target_actor = source_actor;
                }
                self.delta.alarm_active = true;
            }
            WildlifeState::Warning
            | WildlifeState::Flee
            | WildlifeState::Charge
            | WildlifeState::Recover => {}
        }
    }

    /// Selects the single most urgent perceived threat outside sanctuary
    /// deterministically: smallest `(dist_mm - fid_mm)` margin first, breaking ties by highest
    /// `threat_level`, then lowest `actor_id`.
    fn select_primary_threat(
        &self,
        perception: &PerceptionWindow,
    ) -> Option<(PerceivedThreat, i64, i64)> {
        let refuge_dist = self.refuge_dist_mm();
        let mut best: Option<(PerceivedThreat, i64, i64, i128)> = None;
        for &threat in perception.as_slice().iter().filter(|t| !t.in_sanctuary) {
            let dist = distance_mm(self.pos_mm, threat.pos_mm);
            let fid = fid_mm(threat.threat_level, refuge_dist, self.resource_value_bp);
            let margin = i128::from(dist) - i128::from(fid);
            let replace = match best {
                None => true,
                Some((prev, _, _, prev_margin)) => {
                    (
                        margin,
                        std::cmp::Reverse(threat.threat_level),
                        threat.actor_id,
                    ) < (
                        prev_margin,
                        std::cmp::Reverse(prev.threat_level),
                        prev.actor_id,
                    )
                }
            };
            if replace {
                best = Some((threat, dist, fid, margin));
            }
        }
        best.map(|(threat, dist, fid, _)| (threat, dist, fid))
    }
}

#[derive(Clone, Copy)]
struct AlarmBroadcast {
    sender_idx: usize,
    pos_mm: [i64; 2],
    radius_mm: i64,
    target_actor: Option<u32>,
    threat_level: u16,
}

/// Fixed-capacity wildlife pack supporting bounded group-alarm propagation
/// with zero heap allocations in [`WildlifePack::step`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WildlifePack {
    members: [Option<WildlifeMember>; MAX_PACK_SIZE],
    len: u8,
}

impl Default for WildlifePack {
    fn default() -> Self {
        Self::new()
    }
}

impl WildlifePack {
    pub const fn new() -> Self {
        Self {
            members: [None; MAX_PACK_SIZE],
            len: 0,
        }
    }

    pub const fn len(&self) -> usize {
        self.len as usize
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Adds a wildlife member if capacity (`MAX_PACK_SIZE`) permits.
    /// Returns `false` if full or if `member.id` is already present.
    pub fn push(&mut self, member: WildlifeMember) -> bool {
        let count = self.len as usize;
        if count >= MAX_PACK_SIZE {
            return false;
        }
        let mut i = 0;
        while i < count {
            if let Some(existing) = self.members[i]
                && existing.id == member.id
            {
                return false;
            }
            i += 1;
        }
        self.members[count] = Some(member);
        self.len += 1;
        true
    }

    pub fn member(&self, index: usize) -> Option<&WildlifeMember> {
        if index < self.len as usize {
            self.members[index].as_ref()
        } else {
            None
        }
    }

    pub fn member_mut(&mut self, index: usize) -> Option<&mut WildlifeMember> {
        if index < self.len as usize {
            self.members[index].as_mut()
        } else {
            None
        }
    }

    /// Steps every pack member against one shared `perception`.
    pub fn step(&mut self, perception: &PerceptionWindow) {
        self.step_with(|_| perception);
    }

    /// Steps the member at each index against the window at the same index,
    /// as filled by [`WildlifeMember::perceive`].
    pub fn step_each(&mut self, perceptions: &[PerceptionWindow; MAX_PACK_SIZE]) {
        self.step_with(|i| &perceptions[i]);
    }

    /// Steps every pack member and propagates bounded group alarms in two
    /// deterministic, allocation-free passes.
    fn step_with<'a>(&mut self, perception: impl Fn(usize) -> &'a PerceptionWindow) {
        let count = self.len as usize;
        let mut broadcasts: [Option<AlarmBroadcast>; MAX_PACK_SIZE] = [None; MAX_PACK_SIZE];
        let mut broadcast_len = 0usize;

        // Pass 1: individual perception & state update.
        let mut i = 0;
        while i < count {
            if let Some(member) = self.members[i].as_mut() {
                member.step(perception(i));
                if member.delta.alarm_active {
                    let inherited_threat = ((u32::from(member.delta.threat_level)
                        * u32::from(ALARM_THREAT_ATTENUATION_BP))
                        / (BPS_SCALE as u32)) as u16;
                    broadcasts[broadcast_len] = Some(AlarmBroadcast {
                        sender_idx: i,
                        pos_mm: member.pos_mm,
                        radius_mm: member.profile.alarm_radius_mm.max(0),
                        target_actor: member.delta.target_actor,
                        threat_level: inherited_threat,
                    });
                    broadcast_len += 1;
                }
            }
            i += 1;
        }

        // Pass 2: simultaneous group-alarm propagation within radius.
        let mut b = 0;
        while b < broadcast_len {
            if let Some(signal) = broadcasts[b] {
                let mut j = 0;
                while j < count {
                    if j != signal.sender_idx
                        && let Some(receiver) = self.members[j].as_mut()
                        && within_radius_mm(signal.pos_mm, receiver.pos_mm, signal.radius_mm)
                    {
                        receiver.receive_alarm(signal.target_actor, signal.threat_level);
                    }
                    j += 1;
                }
            }
            b += 1;
        }
    }

    /// Exports only non-calm deltas so undisturbed wildlife consumes `0 B` of
    /// persistent state.
    pub fn to_snapshot(&self) -> WildlifeSnapshot {
        let mut active_deltas = BTreeMap::new();
        let count = self.len as usize;
        let mut i = 0;
        while i < count {
            if let Some(member) = self.members[i]
                && !member.delta.is_default()
            {
                active_deltas.insert(member.id, member.delta);
            }
            i += 1;
        }
        WildlifeSnapshot { active_deltas }
    }

    /// Validates and atomically restores active deltas onto matching pack
    /// members; members absent from `snapshot` reset cleanly to undisturbed
    /// `Calm`. If any delta violates state-intrinsic or profile-dependent
    /// invariants, returns `Err` without mutating the pack.
    pub fn apply_snapshot(
        &mut self,
        snapshot: &WildlifeSnapshot,
    ) -> Result<(), WildlifeDeltaError> {
        for delta in snapshot.active_deltas.values() {
            delta.validate()?;
        }
        let count = self.len as usize;
        let mut i = 0;
        while i < count {
            if let Some(member) = self.members[i].as_ref()
                && let Some(delta) = snapshot.active_deltas.get(&member.id)
            {
                delta.validate_for_member(member)?;
            }
            i += 1;
        }
        i = 0;
        while i < count {
            if let Some(member) = self.members[i].as_mut() {
                if let Some(&delta) = snapshot.active_deltas.get(&member.id) {
                    member.delta = delta;
                } else {
                    member.delta.reset_calm();
                }
            }
            i += 1;
        }
        Ok(())
    }
}

/// Deterministic, canonical persistence payload for wildlife deltas in a region.
///
/// Calm wildlife entries are pruned so an undisturbed region serializes as `{}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WildlifeSnapshot {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub active_deltas: BTreeMap<u32, WildlifeStateDelta>,
}

impl WildlifeSnapshot {
    pub fn is_empty(&self) -> bool {
        self.active_deltas.is_empty()
    }
}

/// Exact integer squared-distance radius check in `u128` (zero overflow).
pub fn within_radius_mm(a: [i64; 2], b: [i64; 2], radius_mm: i64) -> bool {
    if radius_mm < 0 {
        return false;
    }
    let dx = u128::from(a[0].abs_diff(b[0]));
    let dz = u128::from(a[1].abs_diff(b[1]));
    let dist_sq = dx.saturating_mul(dx).saturating_add(dz.saturating_mul(dz));
    let r = radius_mm as u128;
    dist_sq <= r.saturating_mul(r)
}

/// Deterministic floor integer Euclidean distance in millimetres using `u128::isqrt`.
pub fn distance_mm(a: [i64; 2], b: [i64; 2]) -> i64 {
    let dx = u128::from(a[0].abs_diff(b[0]));
    let dz = u128::from(a[1].abs_diff(b[1]));
    let dist_sq = dx.saturating_mul(dx).saturating_add(dz.saturating_mul(dz));
    dist_sq.isqrt().min(i64::MAX as u128) as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{digest, heap};
    use proptest::prelude::*;

    fn defensive_member(id: u32, pos_mm: [i64; 2]) -> WildlifeMember {
        WildlifeMember::new(
            id,
            pos_mm,
            [pos_mm[0] + 2_000, pos_mm[1]],
            7_500,
            WildlifeProfile::default(),
        )
    }

    fn skittish_member(id: u32, pos_mm: [i64; 2]) -> WildlifeMember {
        WildlifeMember::new(
            id,
            pos_mm,
            [pos_mm[0] + 8_000, pos_mm[1]],
            1_000,
            WildlifeProfile::default(),
        )
    }

    #[test]
    fn two_phase_warning_precedes_every_charge_and_recovers() {
        let mut mob = defensive_member(1, [0, 0]);
        let mut window = PerceptionWindow::new();
        window.push(PerceivedThreat {
            actor_id: 7,
            pos_mm: [2_000, 0],
            threat_level: 5_000,
            in_sanctuary: false,
        });

        let mut seen = Vec::new();
        for _ in 0..200 {
            mob.step(&window);
            if seen.last().copied() != Some(mob.delta.state) {
                seen.push(mob.delta.state);
            }
            if mob.delta.state == WildlifeState::Recover {
                break;
            }
        }
        assert_eq!(
            seen,
            vec![
                WildlifeState::Alert,
                WildlifeState::Warning,
                WildlifeState::Charge,
                WildlifeState::Recover,
            ]
        );
        assert_eq!(mob.delta.acoustic_cue(), AcousticCue::Silent);

        // Once the threat leaves, Recover -> Calm restores 0 B default state.
        let empty = PerceptionWindow::new();
        for _ in 0..RECOVER_DURATION_TICKS + 2 {
            mob.step(&empty);
        }
        assert_eq!(mob.delta.state, WildlifeState::Calm);
        assert!(mob.delta.is_default());
    }

    #[test]
    fn replacement_gets_a_full_warning_even_after_restore() {
        let threat = |actor_id| {
            let mut window = PerceptionWindow::new();
            window.push(PerceivedThreat {
                actor_id,
                pos_mm: [2_000, 0],
                threat_level: 5_000,
                in_sanctuary: false,
            });
            window
        };
        let mut mob = defensive_member(1, [0, 0]);
        let first = threat(7);
        let replacement = threat(8);
        for _ in 0..ALERT_TO_WARNING_TICKS + WARNING_TELEGRAPH_TICKS - 1 {
            mob.step(&first);
        }
        assert_eq!(mob.delta.state, WildlifeState::Warning);
        assert_eq!(mob.delta.phase_ticks, WARNING_TELEGRAPH_TICKS);
        let mut unchanged = mob;
        unchanged.step(&first);
        assert_eq!(unchanged.delta.state, WildlifeState::Charge);

        for tick in 1..=WARNING_TELEGRAPH_TICKS {
            let (_, alloc) = heap::allocated(|| mob.step(&replacement));
            assert_eq!(alloc.calls, 0);
            assert_eq!(mob.delta.state, WildlifeState::Warning);
            assert_eq!(mob.delta.target_actor, Some(8));
            assert_eq!(mob.delta.phase_ticks, tick);
            if tick == WARNING_TELEGRAPH_TICKS / 2 {
                let saved = serde_json::to_vec(&mob).unwrap();
                let restored: WildlifeMember = serde_json::from_slice(&saved).unwrap();
                assert_eq!(restored, mob);
                mob = restored;
            }
        }
        mob.step(&replacement);
        assert_eq!(mob.delta.state, WildlifeState::Charge);
        assert_eq!(mob.delta.target_actor, Some(8));
    }

    #[test]
    fn calm_wildlife_persists_zero_bytes_of_delta() {
        let mut pack = WildlifePack::new();
        assert!(pack.push(defensive_member(1, [0, 0])));
        assert!(pack.push(skittish_member(2, [5_000, 0])));

        let calm_snap = pack.to_snapshot();
        assert!(calm_snap.is_empty());
        assert_eq!(serde_json::to_string(&calm_snap).unwrap(), "{}");

        // Individual member omits `delta` completely when Calm.
        let member_json = serde_json::to_string(pack.member(0).unwrap()).unwrap();
        assert!(!member_json.contains("\"delta\""));

        // Disturb, verify delta appears, then let calm return and verify 0 B pruning.
        let mut window = PerceptionWindow::new();
        window.push(PerceivedThreat {
            actor_id: 42,
            pos_mm: [1_000, 0],
            threat_level: 4_000,
            in_sanctuary: false,
        });
        pack.step(&window);
        assert!(!pack.to_snapshot().is_empty());

        let empty = PerceptionWindow::new();
        for _ in 0..(CALM_DECAY_TICKS + FLEE_COOLDOWN_TICKS + 10) {
            pack.step(&empty);
        }
        let restored_snap = pack.to_snapshot();
        assert!(restored_snap.is_empty());
        assert_eq!(serde_json::to_string(&restored_snap).unwrap(), "{}");
    }

    #[test]
    fn group_alarm_propagates_within_radius_without_heap_allocations() {
        let mut pack = WildlifePack::new();
        // Member 1 perceives the threat directly (6 m <= FID 13.37 m) and flees,
        // broadcasting an alarm within 12 m. Member 2 is outside its own FID
        // (16 m > 13.37 m) but within Member 1's 12 m alarm radius (10 m).
        // Member 3 is 30 m away and remains undisturbed Calm.
        assert!(pack.push(skittish_member(1, [0, 0])));
        assert!(pack.push(skittish_member(2, [10_000, 0])));
        assert!(pack.push(skittish_member(3, [30_000, 0])));

        let mut window = PerceptionWindow::new();
        window.push(PerceivedThreat {
            actor_id: 9,
            pos_mm: [-6_000, 0],
            threat_level: 5_000,
            in_sanctuary: false,
        });

        let (_, alloc) = heap::allocated(|| {
            for _ in 0..=ALERT_TO_WARNING_TICKS + 2 {
                pack.step(&window);
            }
        });
        assert_eq!(alloc.calls, 0, "WildlifePack::step must not heap-allocate");
        assert_eq!(pack.member(0).unwrap().delta.state, WildlifeState::Flee);
        assert_eq!(pack.member(1).unwrap().delta.state, WildlifeState::Alert);
        assert!(pack.member(1).unwrap().delta.alarm_active);
        assert_eq!(pack.member(2).unwrap().delta.state, WildlifeState::Calm);
    }

    #[test]
    fn sanctuary_prevents_charge_and_aborts_escalation() {
        let mut mob = defensive_member(1, [0, 0]);
        let mut window = PerceptionWindow::new();
        window.push(PerceivedThreat {
            actor_id: 3,
            pos_mm: [1_000, 0],
            threat_level: 5_000,
            in_sanctuary: true,
        });
        for _ in 0..100 {
            mob.step(&window);
        }
        assert_eq!(mob.delta.state, WildlifeState::Calm);
        assert!(mob.delta.is_default());
    }

    #[test]
    fn serde_rejects_unknown_fields_and_round_trips_deterministically() {
        let bad = r#"{"state":"Alert","bogus":1}"#;
        assert!(serde_json::from_str::<WildlifeStateDelta>(bad).is_err());

        let mut pack_a = WildlifePack::new();
        let mut pack_b = WildlifePack::new();
        for id in 1..=4 {
            let pos = [i64::from(id) * 2_500, 0];
            pack_a.push(defensive_member(id, pos));
            pack_b.push(defensive_member(id, pos));
        }
        let mut window = PerceptionWindow::new();
        window.push(PerceivedThreat {
            actor_id: 11,
            pos_mm: [3_000, 500],
            threat_level: 6_000,
            in_sanctuary: false,
        });
        for _ in 0..80 {
            pack_a.step(&window);
            pack_b.step(&window);
        }
        let snap_a = pack_a.to_snapshot();
        let snap_b = pack_b.to_snapshot();
        assert_eq!(snap_a, snap_b);
        assert_eq!(digest(&snap_a).unwrap(), digest(&snap_b).unwrap());

        let encoded = serde_json::to_string(&snap_a).unwrap();
        let decoded: WildlifeSnapshot = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, snap_a);

        let mut restored = WildlifePack::new();
        for id in 1..=4 {
            restored.push(defensive_member(id, [i64::from(id) * 2_500, 0]));
        }
        restored.apply_snapshot(&decoded).unwrap();
        assert_eq!(restored.to_snapshot(), snap_a);
    }

    #[test]
    fn extreme_i64_coordinates_never_overflow_distance_or_radius() {
        assert!(!within_radius_mm(
            [i64::MIN, i64::MIN],
            [i64::MAX, i64::MAX],
            i64::MAX
        ));
        assert!(!within_radius_mm([i64::MIN, 0], [i64::MAX, 0], i64::MAX));
        assert!(within_radius_mm([0, 0], [i64::MAX, 0], i64::MAX));
        assert!(within_radius_mm(
            [i64::MIN, i64::MAX],
            [i64::MIN, i64::MAX],
            0
        ));
        assert!(!within_radius_mm(
            [i64::MIN, i64::MAX],
            [i64::MIN, i64::MAX],
            -1
        ));
        assert_eq!(
            distance_mm([i64::MIN, i64::MIN], [i64::MAX, i64::MAX]),
            i64::MAX
        );
        assert_eq!(distance_mm([i64::MIN, 0], [i64::MAX, 0]), i64::MAX);
        assert_eq!(distance_mm([i64::MIN, i64::MAX], [i64::MIN, i64::MAX]), 0);
    }

    #[test]
    fn forged_charge_and_invalid_snapshot_states_are_rejected() {
        // Forged Charge with zero phase ticks and no target must fail deserialization
        // both standalone and embedded inside a WildlifeSnapshot payload.
        assert!(serde_json::from_str::<WildlifeStateDelta>(r#"{"state":"Charge"}"#).is_err());
        assert!(
            serde_json::from_str::<WildlifeSnapshot>(
                r#"{"active_deltas":{"1":{"state":"Charge"}}}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<WildlifeStateDelta>(r#"{"state":"Charge","phase_ticks":1}"#)
                .is_err()
        );
        assert!(
            serde_json::from_str::<WildlifeStateDelta>(
                r#"{"state":"Charge","phase_ticks":1,"target_actor":7}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<WildlifeStateDelta>(r#"{"state":"Calm","phase_ticks":1}"#)
                .is_err()
        );
        assert!(
            serde_json::from_str::<WildlifeStateDelta>(
                r#"{"state":"Alert","phase_ticks":0,"target_actor":7}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<WildlifeStateDelta>(
                r#"{"state":"Warning","phase_ticks":1,"target_actor":7,"alarm_active":true,"calm_ticks":1}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<WildlifeStateDelta>(
                r#"{"state":"Alert","phase_ticks":1,"target_actor":7,"threat_level":10001}"#
            )
            .is_err()
        );

        // Forged Charge snapshot constructed directly in Rust must be rejected by apply_snapshot.
        let mut pack = WildlifePack::new();
        pack.push(defensive_member(1, [0, 0]));
        pack.push(skittish_member(2, [5_000, 0]));

        let mut forged_zero_charge = WildlifeSnapshot::default();
        forged_zero_charge.active_deltas.insert(
            1,
            WildlifeStateDelta {
                state: WildlifeState::Charge,
                phase_ticks: 0,
                calm_ticks: 0,
                threat_level: 0,
                target_actor: None,
                alarm_active: false,
            },
        );
        assert_eq!(
            pack.apply_snapshot(&forged_zero_charge),
            Err(WildlifeDeltaError::ZeroPhaseTicks)
        );
        assert!(pack.member(0).unwrap().delta.is_default());

        // Structurally valid Charge delta is still invalid for a skittish member;
        // atomic rejection must leave member 1 untouched as well.
        let valid_charge = WildlifeStateDelta {
            state: WildlifeState::Charge,
            phase_ticks: 1,
            calm_ticks: 0,
            threat_level: 4_000,
            target_actor: Some(7),
            alarm_active: true,
        };
        let mut skittish_charge = WildlifeSnapshot::default();
        skittish_charge.active_deltas.insert(1, valid_charge);
        skittish_charge.active_deltas.insert(2, valid_charge);
        assert!(matches!(
            pack.apply_snapshot(&skittish_charge),
            Err(WildlifeDeltaError::DefensiveStateDisallowed {
                state: WildlifeState::Charge,
                ..
            })
        ));
        assert!(pack.member(0).unwrap().delta.is_default());
        assert!(pack.member(1).unwrap().delta.is_default());

        // Overwhelmed threat_level and excessive phase_ticks in Charge must be rejected.
        let mut overwhelmed_charge = WildlifeSnapshot::default();
        overwhelmed_charge.active_deltas.insert(
            1,
            WildlifeStateDelta {
                threat_level: DEFAULT_OVERWHELM_THREAT_LEVEL + 1,
                ..valid_charge
            },
        );
        assert!(matches!(
            pack.apply_snapshot(&overwhelmed_charge),
            Err(WildlifeDeltaError::OverwhelmedInDefensiveState {
                state: WildlifeState::Charge,
                ..
            })
        ));

        let mut overlong_charge = WildlifeSnapshot::default();
        overlong_charge.active_deltas.insert(
            1,
            WildlifeStateDelta {
                phase_ticks: CHARGE_DURATION_TICKS + 1,
                ..valid_charge
            },
        );
        assert!(matches!(
            pack.apply_snapshot(&overlong_charge),
            Err(WildlifeDeltaError::PhaseTicksExceedProfile {
                state: WildlifeState::Charge,
                ..
            })
        ));

        // Forged WildlifeMember JSON combining skittish resource_value_bp with Charge delta.
        let mut forged_member = skittish_member(9, [0, 0]);
        forged_member.delta = valid_charge;
        let forged_member_json = serde_json::to_string(&forged_member).unwrap();
        assert!(serde_json::from_str::<WildlifeMember>(&forged_member_json).is_err());
    }

    #[test]
    fn active_charge_checks_committed_target_sanctuary_with_two_actors() {
        // Case A: Committed target (actor 7) enters sanctuary while a closer,
        // higher-threat second actor (actor 8, outside sanctuary) is present.
        // Charge must still abort immediately to Recover.
        let mut mob = defensive_member(1, [0, 0]);
        let mut setup = PerceptionWindow::new();
        setup.push(PerceivedThreat {
            actor_id: 7,
            pos_mm: [2_000, 0],
            threat_level: 5_000,
            in_sanctuary: false,
        });
        for _ in 0..200 {
            mob.step(&setup);
            if mob.delta.state == WildlifeState::Charge {
                break;
            }
        }
        assert_eq!(mob.delta.state, WildlifeState::Charge);
        assert_eq!(mob.delta.target_actor, Some(7));
        assert_eq!(mob.delta.phase_ticks, 1);

        let mut two_actors_target_safe = PerceptionWindow::new();
        two_actors_target_safe.push(PerceivedThreat {
            actor_id: 7,
            pos_mm: [3_000, 0],
            threat_level: 4_000,
            in_sanctuary: true,
        });
        two_actors_target_safe.push(PerceivedThreat {
            actor_id: 8,
            pos_mm: [1_000, 0],
            threat_level: 8_000,
            in_sanctuary: false,
        });
        mob.step(&two_actors_target_safe);
        assert_eq!(mob.delta.state, WildlifeState::Recover);

        // Case B: Committed target (actor 7) remains outside sanctuary while a
        // closer, higher-threat second actor (actor 8) IS inside sanctuary.
        // Charge must continue against actor 7.
        let mut mob_b = defensive_member(2, [0, 0]);
        for _ in 0..200 {
            mob_b.step(&setup);
            if mob_b.delta.state == WildlifeState::Charge {
                break;
            }
        }
        assert_eq!(mob_b.delta.state, WildlifeState::Charge);
        assert_eq!(mob_b.delta.target_actor, Some(7));

        let mut two_actors_bystander_safe = PerceptionWindow::new();
        two_actors_bystander_safe.push(PerceivedThreat {
            actor_id: 7,
            pos_mm: [3_000, 0],
            threat_level: 4_000,
            in_sanctuary: false,
        });
        two_actors_bystander_safe.push(PerceivedThreat {
            actor_id: 8,
            pos_mm: [1_000, 0],
            threat_level: 8_000,
            in_sanctuary: true,
        });
        mob_b.step(&two_actors_bystander_safe);
        assert_eq!(mob_b.delta.state, WildlifeState::Charge);
        assert_eq!(mob_b.delta.phase_ticks, 2);
    }

    proptest! {
        #[test]
        fn fid_monotonicity_and_bounds(
            t1 in 0u16..=10_000,
            t2 in 0u16..=10_000,
            r1 in -50_000i64..=50_000,
            r2 in -50_000i64..=50_000,
            v1 in 0u16..=10_000,
            v2 in 0u16..=10_000,
        ) {
            let (t_lo, t_hi) = if t1 <= t2 { (t1, t2) } else { (t2, t1) };
            let (r_lo, r_hi) = if r1 <= r2 { (r1, r2) } else { (r2, r1) };
            let (v_lo, v_hi) = if v1 <= v2 { (v1, v2) } else { (v2, v1) };

            let base = fid_mm(t_lo, r_lo, v_lo);
            prop_assert!((DEFAULT_MIN_FID_MM..=DEFAULT_MAX_FID_MM).contains(&base));
            // Higher threat => >= FID
            prop_assert!(fid_mm(t_hi, r_lo, v_lo) >= base);
            // Farther refuge => >= FID (closer refuge => <= FID)
            prop_assert!(fid_mm(t_lo, r_hi, v_lo) >= base);
            // Higher resource value => <= FID
            prop_assert!(fid_mm(t_lo, r_lo, v_hi) <= base);
        }

        #[test]
        fn charge_never_occurs_without_prior_warning_telegraph(
            resource_bp in 0u16..=10_000,
            threat_level in 0u16..=10_000,
            dist_mm in 500i64..=20_000,
        ) {
            let mut mob = WildlifeMember::new(
                1,
                [0, 0],
                [4_000, 0],
                resource_bp,
                WildlifeProfile::default(),
            );
            let mut window = PerceptionWindow::new();
            window.push(PerceivedThreat {
                actor_id: 1,
                pos_mm: [dist_mm, 0],
                threat_level,
                in_sanctuary: false,
            });
            let mut prev = mob.delta.state;
            for _ in 0..120 {
                mob.step(&window);
                prop_assert_eq!(mob.delta.validate_for_member(&mob), Ok(()));
                let next = mob.delta.state;
                if next == WildlifeState::Charge && prev != WildlifeState::Charge {
                    prop_assert_eq!(prev, WildlifeState::Warning);
                }
                prev = next;
            }
        }
    }
}
