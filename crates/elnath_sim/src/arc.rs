//! 4-phase *Kishōtenketsu* conflict-optional cozy story arc FSM with
//! Three-Clue Rule validation and closed-world fact citation guarding.
//!
//! - **Phases:** `Ki` (Introduction) -> `Sho` (Development) -> `Ten`
//!   (Twist/Reversal) -> `Ketsu` (Resolution).
//! - **Zero forced combat & zero failure states:** Every arc requires at least
//!   one peaceful [`ResolutionPath`] (`Craft`, `Dialogue`, `Observation`,
//!   `SharedTea`, `CivicAid`) and never enters a "Quest Failed" state across
//!   dormant `fast_forward` intervals (`0..=30` days).
//! - **Three-Clue Rule:** Every *Ten* twist requires `>= 3` independent
//!   discoverable clues spanning `>= 2` distinct [`ClueChannel`]s, with zero
//!   prerequisite cycles or soft-locks.
//! - **Memory budget:** `<= 1_720 B` serialized/active state per arc and
//!   `0 B` idle overhead when omitted via [`RegionArcSlot::is_idle`].
//! - **100% pure integer & deterministic:** zero floats, zero wall clocks,
//!   zero `HashMap`/`HashSet`.

use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};
use std::fmt;

/// Strict maximum serialized byte budget for an active story arc.
pub const MAX_ACTIVE_ARC_BYTES: usize = 1_720;
/// Minimum independent discoverable clues required to unlock any *Ten* twist.
pub const MIN_TWIST_CLUES: usize = 3;
/// Minimum distinct clue discovery channels required for Three-Clue Rule resilience.
pub const MIN_TWIST_CHANNELS: usize = 2;
/// Maximum clues stored in one active story arc.
pub const MAX_ARC_CLUES: usize = 12;
/// Maximum closed-world facts permitted for dialogue/LLM citation in one arc.
pub const MAX_PERMITTED_FACTS: usize = 32;
/// Dormant days after which an unattended arc gently concludes without failing.
pub const GENTLE_SETTLE_DAYS: u64 = 14;

/// Four phases of a *Kishōtenketsu* conflict-optional narrative arc.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ArcPhase {
    /// Introduction (*Ki*): establishes setting, cast, and initial hook.
    Ki,
    /// Development (*Shō*): deepens context and gathers clues across channels.
    Sho,
    /// Twist / Reversal (*Ten*): unexpected perspective shift (no forced combat).
    Ten,
    /// Resolution (*Ketsu*): peaceful reconciliation or gentle conclusion.
    Ketsu,
}

impl ArcPhase {
    /// Static Fluent key for HUD / chronicle display.
    pub const fn fluent_key(self) -> &'static str {
        match self {
            Self::Ki => "arc-phase-ki",
            Self::Sho => "arc-phase-sho",
            Self::Ten => "arc-phase-ten",
            Self::Ketsu => "arc-phase-ketsu",
        }
    }
}

/// Peaceful, conflict-optional ways to resolve a *Kishōtenketsu* arc at *Ketsu*.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ResolutionPath {
    Craft,
    Dialogue,
    Observation,
    SharedTea,
    CivicAid,
}

impl ResolutionPath {
    /// Bitmask of all valid peaceful resolution paths.
    pub const ALL_MASK: u8 = 0b0001_1111;

    /// Single-bit mask identifying this resolution path.
    pub const fn bit(self) -> u8 {
        match self {
            Self::Craft => 1 << 0,
            Self::Dialogue => 1 << 1,
            Self::Observation => 1 << 2,
            Self::SharedTea => 1 << 3,
            Self::CivicAid => 1 << 4,
        }
    }

    /// Static Fluent key for this peaceful resolution path.
    pub const fn fluent_key(self) -> &'static str {
        match self {
            Self::Craft => "arc-resolve-craft",
            Self::Dialogue => "arc-resolve-dialogue",
            Self::Observation => "arc-resolve-observation",
            Self::SharedTea => "arc-resolve-shared-tea",
            Self::CivicAid => "arc-resolve-civic-aid",
        }
    }
}

/// Terminal or live outcome of a cozy arc. Contains zero failure variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArcOutcome {
    /// Still unfolding across `Ki`, `Sho`, or `Ten`.
    InProgress,
    /// Completed peacefully at `Ketsu` through a non-combat [`ResolutionPath`].
    Resolved(ResolutionPath),
    /// Settled harmoniously during extended regional dormancy without penalty.
    GentlyConcluded,
}

impl ArcOutcome {
    pub const fn is_complete(self) -> bool {
        !matches!(self, Self::InProgress)
    }
}

/// Independent channels through which a player can uncover a clue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ClueChannel {
    Dialogue,
    CraftInspection,
    EnvironmentObservation,
    BroadsheetNotice,
    ResidentMemory,
}

impl ClueChannel {
    const fn bit(self) -> u8 {
        match self {
            Self::Dialogue => 1 << 0,
            Self::CraftInspection => 1 << 1,
            Self::EnvironmentObservation => 1 << 2,
            Self::BroadsheetNotice => 1 << 3,
            Self::ResidentMemory => 1 << 4,
        }
    }
}

/// Nonzero identifier of a clue within an arc.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ClueId(pub u16);

/// Nonzero identifier of a closed-world narrative fact for citation guards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct FactId(pub u16);

/// Definition of one discoverable clue node in an arc's Three-Clue graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClueSpec {
    #[serde(rename = "i")]
    pub id: ClueId,
    #[serde(rename = "ch")]
    pub channel: ClueChannel,
    #[serde(rename = "f")]
    pub fact_id: FactId,
    #[serde(default, rename = "p")]
    pub prerequisite: Option<ClueId>,
    #[serde(rename = "t")]
    pub unlocks_twist: bool,
}

/// Summary returned by [`validate_three_clue_graph`] for verified clue graphs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreeClueReport {
    pub total_clues: usize,
    pub independent_twist_clues: usize,
    pub distinct_twist_channels: usize,
}

/// Typed rejection reasons for arc creation, transition, citation, and decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArcError {
    ZeroArcId,
    EmptyClueGraph,
    TooManyClues {
        count: usize,
    },
    ZeroClueId,
    ZeroFactId,
    DuplicateClueId(ClueId),
    UnknownPrerequisite {
        clue: ClueId,
        prerequisite: ClueId,
    },
    PrerequisiteCycle(ClueId),
    InsufficientIndependentTwistClues {
        found: usize,
        required: usize,
    },
    InsufficientTwistChannels {
        found: usize,
        required: usize,
    },
    NoPeacefulResolutionPaths,
    InvalidResolutionMask(u8),
    InvalidTwistThreshold {
        threshold: u8,
        max_allowed: u8,
    },
    TooManyPermittedFacts {
        count: usize,
    },
    DuplicateFactId(FactId),
    UncitedOrFabricatedFact(FactId),
    UnknownClue(ClueId),
    PrerequisiteNotDiscovered {
        clue: ClueId,
        prerequisite: ClueId,
    },
    InvalidPhaseTransition {
        from: ArcPhase,
        to: ArcPhase,
    },
    InsufficientDiscoveredClues {
        discovered: usize,
        required: u8,
    },
    DisallowedResolutionPath(ResolutionPath),
    ArcAlreadyCompleted,
    NonMonotonicDay {
        current: u64,
        previous: u64,
    },
    InvalidDiscoveredMask(u16),
    InconsistentPhaseOutcome {
        phase: ArcPhase,
        outcome: ArcOutcome,
    },
    SerializedBudgetExceeded {
        bytes: usize,
        max_bytes: usize,
    },
    MalformedJson,
}

impl ArcError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ZeroArcId => "Arc ID must be nonzero",
            Self::EmptyClueGraph => "Arc clue graph cannot be empty",
            Self::TooManyClues { .. } => "Arc exceeds MAX_ARC_CLUES",
            Self::ZeroClueId => "ClueId must be nonzero",
            Self::ZeroFactId => "FactId must be nonzero",
            Self::DuplicateClueId(_) => "Duplicate ClueId in arc clue graph",
            Self::UnknownPrerequisite { .. } => "Clue references an unknown prerequisite ClueId",
            Self::PrerequisiteCycle(_) => "Clue prerequisite graph contains a cycle",
            Self::InsufficientIndependentTwistClues { .. } => {
                "Three-Clue Rule violated: fewer than 3 independent twist clues"
            }
            Self::InsufficientTwistChannels { .. } => {
                "Three-Clue Rule violated: twist clues must span at least 2 distinct channels"
            }
            Self::NoPeacefulResolutionPaths => {
                "Conflict-optional arc must allow at least one peaceful ResolutionPath"
            }
            Self::InvalidResolutionMask(_) => "Resolution path bitmask contains unknown bits",
            Self::InvalidTwistThreshold { .. } => {
                "min_clues_for_twist must be in 1..=MIN_TWIST_CLUES"
            }
            Self::TooManyPermittedFacts { .. } => "Arc exceeds MAX_PERMITTED_FACTS",
            Self::DuplicateFactId(_) => "Duplicate FactId in permitted_facts",
            Self::UncitedOrFabricatedFact(_) => {
                "Cited FactId is not in the arc's closed-world permitted_facts"
            }
            Self::UnknownClue(_) => "ClueId does not belong to this arc",
            Self::PrerequisiteNotDiscovered { .. } => {
                "Clue prerequisite has not been discovered yet"
            }
            Self::InvalidPhaseTransition { .. } => "Invalid Kishotenketsu phase transition",
            Self::InsufficientDiscoveredClues { .. } => {
                "Not enough twist clues discovered to enter Ten"
            }
            Self::DisallowedResolutionPath(_) => "Resolution path is not enabled for this arc",
            Self::ArcAlreadyCompleted => "Arc has already reached Ketsu resolution",
            Self::NonMonotonicDay { .. } => "Day timestamp cannot move backwards",
            Self::InvalidDiscoveredMask(_) => {
                "Discovered clue bitmask has out-of-range or prerequisite-violating bits"
            }
            Self::InconsistentPhaseOutcome { .. } => "Arc phase and outcome are inconsistent",
            Self::SerializedBudgetExceeded { .. } => "Active arc exceeds 1,720 B memory budget",
            Self::MalformedJson => "Malformed arc JSON",
        }
    }
}

impl fmt::Display for ArcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for ArcError {}

#[cfg(test)]
thread_local! {
    /// Clue graph validation passes made by this test thread.
    static GRAPH_VALIDATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Validate a clue graph against the **Three-Clue Rule** with zero heap
/// allocations:
/// - `1..=MAX_ARC_CLUES` clues with nonzero, unique [`ClueId`]s and nonzero
///   [`FactId`]s.
/// - Every prerequisite resolves to an existing clue with zero cycles.
/// - At least [`MIN_TWIST_CLUES`] (`3`) twist-unlocking clues lie on
///   **independent root chains** (no shared single-point bottleneck), so
///   missing any 1 or 2 independent clues can never soft-lock progression.
/// - Independent twist clues span at least [`MIN_TWIST_CHANNELS`] (`2`)
///   distinct [`ClueChannel`]s.
pub fn validate_three_clue_graph(clues: &[ClueSpec]) -> Result<ThreeClueReport, ArcError> {
    #[cfg(test)]
    GRAPH_VALIDATIONS.set(GRAPH_VALIDATIONS.get() + 1);
    if clues.is_empty() {
        return Err(ArcError::EmptyClueGraph);
    }
    if clues.len() > MAX_ARC_CLUES {
        return Err(ArcError::TooManyClues { count: clues.len() });
    }

    // 1. Check nonzero IDs and uniqueness.
    for (idx, clue) in clues.iter().enumerate() {
        if clue.id.0 == 0 {
            return Err(ArcError::ZeroClueId);
        }
        if clue.fact_id.0 == 0 {
            return Err(ArcError::ZeroFactId);
        }
        for prior in &clues[..idx] {
            if prior.id == clue.id {
                return Err(ArcError::DuplicateClueId(clue.id));
            }
        }
    }

    // 2. Resolve prerequisite indices into a fixed stack array.
    let mut prereq_idx = [None::<usize>; MAX_ARC_CLUES];
    for (idx, clue) in clues.iter().enumerate() {
        if let Some(pid) = clue.prerequisite {
            if pid == clue.id {
                return Err(ArcError::PrerequisiteCycle(clue.id));
            }
            let Some(found) = clues.iter().position(|other| other.id == pid) else {
                return Err(ArcError::UnknownPrerequisite {
                    clue: clue.id,
                    prerequisite: pid,
                });
            };
            prereq_idx[idx] = Some(found);
        }
    }

    // 3. Walk each node to its root ancestor, rejecting cycles and recording
    //    independent root chains for twist-unlocking clues.
    let mut twist_root_mask: u16 = 0;
    let mut twist_channel_mask: u8 = 0;

    for idx in 0..clues.len() {
        let mut cursor = idx;
        let mut hops = 0usize;
        while let Some(parent) = prereq_idx[cursor] {
            hops += 1;
            if hops > clues.len() {
                return Err(ArcError::PrerequisiteCycle(clues[idx].id));
            }
            cursor = parent;
        }
        if clues[idx].unlocks_twist {
            twist_root_mask |= 1u16 << cursor;
            twist_channel_mask |= clues[cursor].channel.bit();
        }
    }

    let independent_twist_clues = twist_root_mask.count_ones() as usize;
    if independent_twist_clues < MIN_TWIST_CLUES {
        return Err(ArcError::InsufficientIndependentTwistClues {
            found: independent_twist_clues,
            required: MIN_TWIST_CLUES,
        });
    }

    let distinct_twist_channels = twist_channel_mask.count_ones() as usize;
    if distinct_twist_channels < MIN_TWIST_CHANNELS {
        return Err(ArcError::InsufficientTwistChannels {
            found: distinct_twist_channels,
            required: MIN_TWIST_CHANNELS,
        });
    }

    Ok(ThreeClueReport {
        total_clues: clues.len(),
        independent_twist_clues,
        distinct_twist_channels,
    })
}

/// Active 4-phase *Kishōtenketsu* cozy story arc state (`<= 1_720 B` serialized).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawActiveArc")]
pub struct ActiveArc {
    #[serde(rename = "id")]
    pub arc_id: u32,
    #[serde(rename = "r")]
    pub region: [i32; 2],
    #[serde(rename = "p")]
    pub phase: ArcPhase,
    #[serde(rename = "o")]
    pub outcome: ArcOutcome,
    #[serde(rename = "sd")]
    pub started_day: u64,
    #[serde(rename = "ld")]
    pub last_progress_day: u64,
    #[serde(rename = "pm")]
    pub peaceful_paths_mask: u8,
    #[serde(rename = "mt")]
    pub min_clues_for_twist: u8,
    #[serde(rename = "dm")]
    pub discovered_mask: u16,
    #[serde(rename = "c")]
    pub clues: Vec<ClueSpec>,
    #[serde(rename = "f")]
    pub permitted_facts: Vec<FactId>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawActiveArc {
    #[serde(rename = "id")]
    arc_id: u32,
    #[serde(rename = "r")]
    region: [i32; 2],
    #[serde(rename = "p")]
    phase: ArcPhase,
    #[serde(rename = "o")]
    outcome: ArcOutcome,
    #[serde(rename = "sd")]
    started_day: u64,
    #[serde(rename = "ld")]
    last_progress_day: u64,
    #[serde(rename = "pm")]
    peaceful_paths_mask: u8,
    #[serde(rename = "mt")]
    min_clues_for_twist: u8,
    #[serde(rename = "dm")]
    discovered_mask: u16,
    #[serde(rename = "c")]
    clues: Vec<ClueSpec>,
    #[serde(rename = "f")]
    permitted_facts: Vec<FactId>,
}

impl TryFrom<RawActiveArc> for ActiveArc {
    type Error = ArcError;

    fn try_from(raw: RawActiveArc) -> Result<Self, Self::Error> {
        let arc = Self {
            arc_id: raw.arc_id,
            region: raw.region,
            phase: raw.phase,
            outcome: raw.outcome,
            started_day: raw.started_day,
            last_progress_day: raw.last_progress_day,
            peaceful_paths_mask: raw.peaceful_paths_mask,
            min_clues_for_twist: raw.min_clues_for_twist,
            discovered_mask: raw.discovered_mask,
            clues: raw.clues,
            permitted_facts: raw.permitted_facts,
        };
        arc.validate()?;
        Ok(arc)
    }
}

impl ActiveArc {
    /// Start a new validated *Kishōtenketsu* arc in [`ArcPhase::Ki`].
    pub fn start(
        arc_id: u32,
        region: [i32; 2],
        started_day: u64,
        clues: Vec<ClueSpec>,
        peaceful_paths_mask: u8,
        min_clues_for_twist: u8,
        extra_facts: &[FactId],
    ) -> Result<Self, ArcError> {
        if arc_id == 0 {
            return Err(ArcError::ZeroArcId);
        }
        if peaceful_paths_mask == 0 {
            return Err(ArcError::NoPeacefulResolutionPaths);
        }
        if (peaceful_paths_mask & !ResolutionPath::ALL_MASK) != 0 {
            return Err(ArcError::InvalidResolutionMask(peaceful_paths_mask));
        }
        let report = validate_three_clue_graph(&clues)?;
        let max_allowed = report.independent_twist_clues.min(MIN_TWIST_CLUES) as u8;
        if min_clues_for_twist == 0 || min_clues_for_twist > max_allowed {
            return Err(ArcError::InvalidTwistThreshold {
                threshold: min_clues_for_twist,
                max_allowed,
            });
        }

        let mut permitted_facts = Vec::with_capacity(clues.len().saturating_add(extra_facts.len()));
        for clue in &clues {
            if !permitted_facts.contains(&clue.fact_id) {
                permitted_facts.push(clue.fact_id);
            }
        }
        for &fact in extra_facts {
            if fact.0 == 0 {
                return Err(ArcError::ZeroFactId);
            }
            if !permitted_facts.contains(&fact) {
                permitted_facts.push(fact);
            }
        }
        permitted_facts.sort_unstable();
        if permitted_facts.len() > MAX_PERMITTED_FACTS {
            return Err(ArcError::TooManyPermittedFacts {
                count: permitted_facts.len(),
            });
        }

        let arc = Self {
            arc_id,
            region,
            phase: ArcPhase::Ki,
            outcome: ArcOutcome::InProgress,
            started_day,
            last_progress_day: started_day,
            peaceful_paths_mask,
            min_clues_for_twist,
            discovered_mask: 0,
            clues,
            permitted_facts,
        };
        arc.validate_against(&report)?;
        Ok(arc)
    }

    /// Validate all structural, Three-Clue, bitmask, and phase/outcome invariants.
    pub fn validate(&self) -> Result<ThreeClueReport, ArcError> {
        if self.arc_id == 0 {
            return Err(ArcError::ZeroArcId);
        }
        if self.last_progress_day < self.started_day {
            return Err(ArcError::NonMonotonicDay {
                current: self.last_progress_day,
                previous: self.started_day,
            });
        }
        if self.peaceful_paths_mask == 0 {
            return Err(ArcError::NoPeacefulResolutionPaths);
        }
        if (self.peaceful_paths_mask & !ResolutionPath::ALL_MASK) != 0 {
            return Err(ArcError::InvalidResolutionMask(self.peaceful_paths_mask));
        }

        let report = validate_three_clue_graph(&self.clues)?;
        self.validate_against(&report)?;
        Ok(report)
    }

    /// The invariants that follow the clue graph's, given its `report`.
    fn validate_against(&self, report: &ThreeClueReport) -> Result<(), ArcError> {
        let max_allowed = report.independent_twist_clues.min(MIN_TWIST_CLUES) as u8;
        if self.min_clues_for_twist == 0 || self.min_clues_for_twist > max_allowed {
            return Err(ArcError::InvalidTwistThreshold {
                threshold: self.min_clues_for_twist,
                max_allowed,
            });
        }

        let valid_bits = (1u16 << self.clues.len()).wrapping_sub(1);
        if (self.discovered_mask & !valid_bits) != 0 {
            return Err(ArcError::InvalidDiscoveredMask(self.discovered_mask));
        }
        // Every discovered clue must also have its prerequisite discovered.
        for (idx, clue) in self.clues.iter().enumerate() {
            if (self.discovered_mask & (1u16 << idx)) != 0
                && let Some(pid) = clue.prerequisite
            {
                let Some(p_idx) = self.clues.iter().position(|other| other.id == pid) else {
                    return Err(ArcError::UnknownPrerequisite {
                        clue: clue.id,
                        prerequisite: pid,
                    });
                };
                if (self.discovered_mask & (1u16 << p_idx)) == 0 {
                    return Err(ArcError::InvalidDiscoveredMask(self.discovered_mask));
                }
            }
        }

        if self.permitted_facts.len() > MAX_PERMITTED_FACTS {
            return Err(ArcError::TooManyPermittedFacts {
                count: self.permitted_facts.len(),
            });
        }
        for (idx, &fact) in self.permitted_facts.iter().enumerate() {
            if fact.0 == 0 {
                return Err(ArcError::ZeroFactId);
            }
            if self.permitted_facts[..idx].contains(&fact) {
                return Err(ArcError::DuplicateFactId(fact));
            }
        }
        for clue in &self.clues {
            if !self.permitted_facts.contains(&clue.fact_id) {
                return Err(ArcError::UncitedOrFabricatedFact(clue.fact_id));
            }
        }

        match (self.phase, self.outcome) {
            (ArcPhase::Ki | ArcPhase::Sho, ArcOutcome::InProgress) => {}
            (ArcPhase::Ten, ArcOutcome::InProgress) => {
                if self.discovered_twist_clue_count() < usize::from(self.min_clues_for_twist) {
                    return Err(ArcError::InsufficientDiscoveredClues {
                        discovered: self.discovered_twist_clue_count(),
                        required: self.min_clues_for_twist,
                    });
                }
            }
            (ArcPhase::Ketsu, ArcOutcome::Resolved(path)) => {
                let discovered = self.discovered_twist_clue_count();
                if discovered < usize::from(self.min_clues_for_twist) {
                    return Err(ArcError::InsufficientDiscoveredClues {
                        discovered,
                        required: self.min_clues_for_twist,
                    });
                }
                if (self.peaceful_paths_mask & path.bit()) == 0 {
                    return Err(ArcError::DisallowedResolutionPath(path));
                }
            }
            (ArcPhase::Ketsu, ArcOutcome::GentlyConcluded) => {}
            (phase, outcome) => {
                return Err(ArcError::InconsistentPhaseOutcome { phase, outcome });
            }
        }

        Ok(())
    }

    /// Number of twist-unlocking clues discovered so far.
    pub fn discovered_twist_clue_count(&self) -> usize {
        self.clues
            .iter()
            .enumerate()
            .filter(|(idx, clue)| clue.unlocks_twist && (self.discovered_mask & (1u16 << idx)) != 0)
            .count()
    }

    /// Total clues discovered so far.
    pub const fn discovered_clue_count(&self) -> usize {
        self.discovered_mask.count_ones() as usize
    }

    /// Advance from `Ki` (Introduction) to `Sho` (Development).
    pub fn advance_to_sho(&mut self, day: u64) -> Result<(), ArcError> {
        if self.outcome.is_complete() {
            return Err(ArcError::ArcAlreadyCompleted);
        }
        if self.phase != ArcPhase::Ki {
            return Err(ArcError::InvalidPhaseTransition {
                from: self.phase,
                to: ArcPhase::Sho,
            });
        }
        if day < self.last_progress_day {
            return Err(ArcError::NonMonotonicDay {
                current: day,
                previous: self.last_progress_day,
            });
        }
        self.phase = ArcPhase::Sho;
        self.last_progress_day = day;
        Ok(())
    }

    /// Record discovery of `clue_id` during `Ki` or `Sho`.
    ///
    /// Returns `Ok(true)` if newly discovered, or `Ok(false)` if already known.
    pub fn discover_clue(&mut self, clue_id: ClueId, day: u64) -> Result<bool, ArcError> {
        if self.outcome.is_complete() {
            return Err(ArcError::ArcAlreadyCompleted);
        }
        if !matches!(self.phase, ArcPhase::Ki | ArcPhase::Sho) {
            return Err(ArcError::InvalidPhaseTransition {
                from: self.phase,
                to: ArcPhase::Sho,
            });
        }
        if day < self.last_progress_day {
            return Err(ArcError::NonMonotonicDay {
                current: day,
                previous: self.last_progress_day,
            });
        }
        let Some(idx) = self.clues.iter().position(|c| c.id == clue_id) else {
            return Err(ArcError::UnknownClue(clue_id));
        };
        if let Some(pid) = self.clues[idx].prerequisite {
            let Some(p_idx) = self.clues.iter().position(|c| c.id == pid) else {
                return Err(ArcError::UnknownPrerequisite {
                    clue: clue_id,
                    prerequisite: pid,
                });
            };
            if (self.discovered_mask & (1u16 << p_idx)) == 0 {
                return Err(ArcError::PrerequisiteNotDiscovered {
                    clue: clue_id,
                    prerequisite: pid,
                });
            }
        }
        let bit = 1u16 << idx;
        if (self.discovered_mask & bit) != 0 {
            return Ok(false);
        }
        self.discovered_mask |= bit;
        self.last_progress_day = day;
        Ok(true)
    }

    /// Advance from `Sho` (Development) to `Ten` (Twist/Reversal).
    ///
    /// Re-verifies the Three-Clue Rule (`>= 3` independent clues, `>= 2`
    /// channels) and requires at least `min_clues_for_twist` twist clues
    /// discovered.
    pub fn advance_to_ten(&mut self, day: u64) -> Result<(), ArcError> {
        if self.outcome.is_complete() {
            return Err(ArcError::ArcAlreadyCompleted);
        }
        if self.phase != ArcPhase::Sho {
            return Err(ArcError::InvalidPhaseTransition {
                from: self.phase,
                to: ArcPhase::Ten,
            });
        }
        if day < self.last_progress_day {
            return Err(ArcError::NonMonotonicDay {
                current: day,
                previous: self.last_progress_day,
            });
        }
        let _ = validate_three_clue_graph(&self.clues)?;
        let discovered = self.discovered_twist_clue_count();
        if discovered < usize::from(self.min_clues_for_twist) {
            return Err(ArcError::InsufficientDiscoveredClues {
                discovered,
                required: self.min_clues_for_twist,
            });
        }
        self.phase = ArcPhase::Ten;
        self.last_progress_day = day;
        Ok(())
    }

    /// Resolve the arc peacefully at `Ketsu` through an enabled non-combat
    /// [`ResolutionPath`].
    pub fn resolve(&mut self, path: ResolutionPath, day: u64) -> Result<ArcOutcome, ArcError> {
        if self.outcome.is_complete() {
            return Err(ArcError::ArcAlreadyCompleted);
        }
        if self.phase != ArcPhase::Ten {
            return Err(ArcError::InvalidPhaseTransition {
                from: self.phase,
                to: ArcPhase::Ketsu,
            });
        }
        if day < self.last_progress_day {
            return Err(ArcError::NonMonotonicDay {
                current: day,
                previous: self.last_progress_day,
            });
        }
        let discovered = self.discovered_twist_clue_count();
        if discovered < usize::from(self.min_clues_for_twist) {
            return Err(ArcError::InsufficientDiscoveredClues {
                discovered,
                required: self.min_clues_for_twist,
            });
        }
        if (self.peaceful_paths_mask & path.bit()) == 0 {
            return Err(ArcError::DisallowedResolutionPath(path));
        }
        self.phase = ArcPhase::Ketsu;
        self.outcome = ArcOutcome::Resolved(path);
        self.last_progress_day = day;
        Ok(self.outcome)
    }

    /// Advance dormant time without ever producing a failure state.
    ///
    /// Across `0..=30` days of regional fast-forward, in-progress arcs either
    /// remain cleanly resumable or settle peacefully into
    /// [`ArcOutcome::GentlyConcluded`] once `elapsed_days >= GENTLE_SETTLE_DAYS`.
    pub fn fast_forward_days(&mut self, elapsed_days: u64) -> ArcOutcome {
        self.last_progress_day = self.last_progress_day.saturating_add(elapsed_days);
        if !self.outcome.is_complete() && elapsed_days >= GENTLE_SETTLE_DAYS {
            self.phase = ArcPhase::Ketsu;
            self.outcome = ArcOutcome::GentlyConcluded;
        }
        self.outcome
    }

    /// Closed-world LLM fabrication guard: every cited fact ID must be nonzero
    /// and present in `permitted_facts`.
    pub fn verify_cited_facts(&self, cited_fact_ids: &[FactId]) -> Result<(), ArcError> {
        for &fact in cited_fact_ids {
            if fact.0 == 0 {
                return Err(ArcError::ZeroFactId);
            }
            if !self.permitted_facts.contains(&fact) {
                return Err(ArcError::UncitedOrFabricatedFact(fact));
            }
        }
        Ok(())
    }

    /// Bounded JSON decode enforcing `#[serde(deny_unknown_fields)]`, byte
    /// budget (`<= 1_720 B`), and full invariant validation.
    pub fn from_json(json: &str) -> Result<Self, ArcError> {
        if json.len() > MAX_ACTIVE_ARC_BYTES {
            return Err(ArcError::SerializedBudgetExceeded {
                bytes: json.len(),
                max_bytes: MAX_ACTIVE_ARC_BYTES,
            });
        }
        let raw: RawActiveArc = serde_json::from_str(json).map_err(|_| ArcError::MalformedJson)?;
        Self::try_from(raw)
    }
}

/// Per-region story arc container with `0 B` idle overhead.
///
/// When idle (`active == None`), zero heap memory is allocated and
/// human-readable JSON omits the field completely (`{}` standalone, `0 B` in a
/// parent region save guarded by `skip_serializing_if = "RegionArcSlot::is_idle"`).
/// Positional binary codecs always encode the `Option` tag so round-trips remain
/// unambiguous.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "RawRegionArcSlot")]
pub struct RegionArcSlot {
    active: Option<Box<ActiveArc>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRegionArcSlot {
    #[serde(default)]
    active: Option<Box<ActiveArc>>,
}

impl TryFrom<RawRegionArcSlot> for RegionArcSlot {
    type Error = ArcError;

    fn try_from(raw: RawRegionArcSlot) -> Result<Self, Self::Error> {
        let slot = Self { active: raw.active };
        slot.validate()?;
        Ok(slot)
    }
}

impl Serialize for RegionArcSlot {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let include_active = !serializer.is_human_readable() || self.active.is_some();
        let mut st = serializer.serialize_struct("RegionArcSlot", usize::from(include_active))?;
        if include_active {
            st.serialize_field("active", &self.active)?;
        }
        st.end()
    }
}

impl RegionArcSlot {
    pub const fn idle() -> Self {
        Self { active: None }
    }

    pub const fn is_idle(&self) -> bool {
        self.active.is_none()
    }

    pub fn active(&self) -> Option<&ActiveArc> {
        self.active.as_deref()
    }

    pub fn active_mut(&mut self) -> Option<&mut ActiveArc> {
        self.active.as_deref_mut()
    }

    /// Install a validated active arc into this region slot.
    pub fn set_active(&mut self, arc: ActiveArc) -> Result<(), ArcError> {
        arc.validate()?;
        self.active = Some(Box::new(arc));
        Ok(())
    }

    /// Clear the slot back to idle (`0 B` heap and `0 B` omitted JSON overhead).
    pub fn clear(&mut self) -> Option<ActiveArc> {
        self.active.take().map(|boxed| *boxed)
    }

    pub fn validate(&self) -> Result<(), ArcError> {
        if let Some(arc) = self.active.as_deref() {
            arc.validate()?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod postcard_wire {
    //! Exact postcard v1 wire-format `serde` serializer and deserializer for
    //! verifying the `<= 1_720 B` active arc budget and positional binary
    //! round-trips without adding crate dependencies.

    use serde::de::{self, DeserializeSeed, EnumAccess, SeqAccess, VariantAccess, Visitor};
    use serde::ser::{
        self, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
        SerializeTupleStruct, SerializeTupleVariant,
    };
    use serde::{Deserialize, Serialize};
    use std::fmt;

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct WireError(pub String);

    impl fmt::Display for WireError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.0)
        }
    }

    impl std::error::Error for WireError {}

    impl ser::Error for WireError {
        fn custom<T: fmt::Display>(msg: T) -> Self {
            Self(msg.to_string())
        }
    }

    impl de::Error for WireError {
        fn custom<T: fmt::Display>(msg: T) -> Self {
            Self(msg.to_string())
        }
    }

    fn write_varint_u128(out: &mut Vec<u8>, mut val: u128) {
        loop {
            let byte = (val & 0x7F) as u8;
            val >>= 7;
            if val == 0 {
                out.push(byte);
                break;
            }
            out.push(byte | 0x80);
        }
    }

    fn zigzag_i16(v: i16) -> u16 {
        ((v << 1) ^ (v >> 15)) as u16
    }

    fn zigzag_i32(v: i32) -> u32 {
        ((v << 1) ^ (v >> 31)) as u32
    }

    fn zigzag_i64(v: i64) -> u64 {
        ((v << 1) ^ (v >> 63)) as u64
    }

    fn unzigzag_i16(v: u16) -> i16 {
        ((v >> 1) as i16) ^ -((v & 1) as i16)
    }

    fn unzigzag_i32(v: u32) -> i32 {
        ((v >> 1) as i32) ^ -((v & 1) as i32)
    }

    fn unzigzag_i64(v: u64) -> i64 {
        ((v >> 1) as i64) ^ -((v & 1) as i64)
    }

    pub fn to_allocvec<T: Serialize>(value: &T) -> Result<Vec<u8>, WireError> {
        let mut ser = PostcardSerializer { out: Vec::new() };
        value.serialize(&mut ser)?;
        Ok(ser.out)
    }

    pub fn from_bytes<'de, T: Deserialize<'de>>(bytes: &'de [u8]) -> Result<T, WireError> {
        let mut de = PostcardDeserializer { input: bytes };
        let value = T::deserialize(&mut de)?;
        if !de.input.is_empty() {
            return Err(WireError(format!(
                "trailing bytes after postcard decode: {}",
                de.input.len()
            )));
        }
        Ok(value)
    }

    struct PostcardSerializer {
        out: Vec<u8>,
    }

    impl ser::Serializer for &mut PostcardSerializer {
        type Ok = ();
        type Error = WireError;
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

        fn serialize_bool(self, v: bool) -> Result<(), WireError> {
            self.out.push(u8::from(v));
            Ok(())
        }
        fn serialize_i8(self, v: i8) -> Result<(), WireError> {
            self.out.push(v as u8);
            Ok(())
        }
        fn serialize_i16(self, v: i16) -> Result<(), WireError> {
            write_varint_u128(&mut self.out, u128::from(zigzag_i16(v)));
            Ok(())
        }
        fn serialize_i32(self, v: i32) -> Result<(), WireError> {
            write_varint_u128(&mut self.out, u128::from(zigzag_i32(v)));
            Ok(())
        }
        fn serialize_i64(self, v: i64) -> Result<(), WireError> {
            write_varint_u128(&mut self.out, u128::from(zigzag_i64(v)));
            Ok(())
        }
        fn serialize_u8(self, v: u8) -> Result<(), WireError> {
            self.out.push(v);
            Ok(())
        }
        fn serialize_u16(self, v: u16) -> Result<(), WireError> {
            write_varint_u128(&mut self.out, u128::from(v));
            Ok(())
        }
        fn serialize_u32(self, v: u32) -> Result<(), WireError> {
            write_varint_u128(&mut self.out, u128::from(v));
            Ok(())
        }
        fn serialize_u64(self, v: u64) -> Result<(), WireError> {
            write_varint_u128(&mut self.out, u128::from(v));
            Ok(())
        }
        fn serialize_f32(self, _v: f32) -> Result<(), WireError> {
            Err(WireError("floats forbidden".into()))
        }
        fn serialize_f64(self, _v: f64) -> Result<(), WireError> {
            Err(WireError("floats forbidden".into()))
        }
        fn serialize_char(self, v: char) -> Result<(), WireError> {
            let mut buf = [0u8; 4];
            self.serialize_str(v.encode_utf8(&mut buf))
        }
        fn serialize_str(self, v: &str) -> Result<(), WireError> {
            self.serialize_bytes(v.as_bytes())
        }
        fn serialize_bytes(self, v: &[u8]) -> Result<(), WireError> {
            write_varint_u128(&mut self.out, v.len() as u128);
            self.out.extend_from_slice(v);
            Ok(())
        }
        fn serialize_none(self) -> Result<(), WireError> {
            self.out.push(0);
            Ok(())
        }
        fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<(), WireError> {
            self.out.push(1);
            value.serialize(self)
        }
        fn serialize_unit(self) -> Result<(), WireError> {
            Ok(())
        }
        fn serialize_unit_struct(self, _name: &'static str) -> Result<(), WireError> {
            Ok(())
        }
        fn serialize_unit_variant(
            self,
            _name: &'static str,
            variant_index: u32,
            _variant: &'static str,
        ) -> Result<(), WireError> {
            self.serialize_u32(variant_index)
        }
        fn serialize_newtype_struct<T: ?Sized + Serialize>(
            self,
            _name: &'static str,
            value: &T,
        ) -> Result<(), WireError> {
            value.serialize(self)
        }
        fn serialize_newtype_variant<T: ?Sized + Serialize>(
            self,
            _name: &'static str,
            variant_index: u32,
            _variant: &'static str,
            value: &T,
        ) -> Result<(), WireError> {
            self.serialize_u32(variant_index)?;
            value.serialize(self)
        }
        fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq, WireError> {
            let len = len.ok_or_else(|| WireError("seq requires known length".into()))?;
            write_varint_u128(&mut self.out, len as u128);
            Ok(self)
        }
        fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple, WireError> {
            Ok(self)
        }
        fn serialize_tuple_struct(
            self,
            _name: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeTupleStruct, WireError> {
            Ok(self)
        }
        fn serialize_tuple_variant(
            self,
            _name: &'static str,
            variant_index: u32,
            _variant: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeTupleVariant, WireError> {
            self.serialize_u32(variant_index)?;
            Ok(self)
        }
        fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap, WireError> {
            let len = len.ok_or_else(|| WireError("map requires known length".into()))?;
            write_varint_u128(&mut self.out, len as u128);
            Ok(self)
        }
        fn serialize_struct(
            self,
            _name: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeStruct, WireError> {
            Ok(self)
        }
        fn serialize_struct_variant(
            self,
            _name: &'static str,
            variant_index: u32,
            _variant: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeStructVariant, WireError> {
            self.serialize_u32(variant_index)?;
            Ok(self)
        }
    }

    impl SerializeSeq for &mut PostcardSerializer {
        type Ok = ();
        type Error = WireError;
        fn serialize_element<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), WireError> {
            v.serialize(&mut **self)
        }
        fn end(self) -> Result<(), WireError> {
            Ok(())
        }
    }

    impl SerializeTuple for &mut PostcardSerializer {
        type Ok = ();
        type Error = WireError;
        fn serialize_element<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), WireError> {
            v.serialize(&mut **self)
        }
        fn end(self) -> Result<(), WireError> {
            Ok(())
        }
    }

    impl SerializeTupleStruct for &mut PostcardSerializer {
        type Ok = ();
        type Error = WireError;
        fn serialize_field<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), WireError> {
            v.serialize(&mut **self)
        }
        fn end(self) -> Result<(), WireError> {
            Ok(())
        }
    }

    impl SerializeTupleVariant for &mut PostcardSerializer {
        type Ok = ();
        type Error = WireError;
        fn serialize_field<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), WireError> {
            v.serialize(&mut **self)
        }
        fn end(self) -> Result<(), WireError> {
            Ok(())
        }
    }

    impl SerializeMap for &mut PostcardSerializer {
        type Ok = ();
        type Error = WireError;
        fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), WireError> {
            key.serialize(&mut **self)
        }
        fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), WireError> {
            value.serialize(&mut **self)
        }
        fn end(self) -> Result<(), WireError> {
            Ok(())
        }
    }

    impl SerializeStruct for &mut PostcardSerializer {
        type Ok = ();
        type Error = WireError;
        fn serialize_field<T: ?Sized + Serialize>(
            &mut self,
            _key: &'static str,
            value: &T,
        ) -> Result<(), WireError> {
            value.serialize(&mut **self)
        }
        fn end(self) -> Result<(), WireError> {
            Ok(())
        }
    }

    impl SerializeStructVariant for &mut PostcardSerializer {
        type Ok = ();
        type Error = WireError;
        fn serialize_field<T: ?Sized + Serialize>(
            &mut self,
            _key: &'static str,
            value: &T,
        ) -> Result<(), WireError> {
            value.serialize(&mut **self)
        }
        fn end(self) -> Result<(), WireError> {
            Ok(())
        }
    }

    struct PostcardDeserializer<'de> {
        input: &'de [u8],
    }

    impl<'de> PostcardDeserializer<'de> {
        fn read_u8(&mut self) -> Result<u8, WireError> {
            let (&first, rest) = self
                .input
                .split_first()
                .ok_or_else(|| WireError("unexpected EOF".into()))?;
            self.input = rest;
            Ok(first)
        }

        fn read_varint(&mut self, max_bits: u32) -> Result<u128, WireError> {
            let mut out: u128 = 0;
            let mut shift: u32 = 0;
            loop {
                let byte = self.read_u8()?;
                if shift >= max_bits {
                    return Err(WireError("varint overflow".into()));
                }
                let payload = u128::from(byte & 0x7F);
                let remaining = max_bits - shift;
                if remaining < 7 && (payload >> remaining) != 0 {
                    return Err(WireError("varint bit overflow".into()));
                }
                out |= payload << shift;
                if (byte & 0x80) == 0 {
                    return Ok(out);
                }
                shift += 7;
            }
        }
    }

    impl<'de> de::Deserializer<'de> for &mut PostcardDeserializer<'de> {
        type Error = WireError;

        fn is_human_readable(&self) -> bool {
            false
        }

        fn deserialize_any<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, WireError> {
            Err(WireError("deserialize_any unsupported".into()))
        }
        fn deserialize_bool<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            match self.read_u8()? {
                0 => v.visit_bool(false),
                1 => v.visit_bool(true),
                b => Err(WireError(format!("invalid bool {b}"))),
            }
        }
        fn deserialize_i8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_i8(self.read_u8()? as i8)
        }
        fn deserialize_i16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_i16(unzigzag_i16(self.read_varint(16)? as u16))
        }
        fn deserialize_i32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_i32(unzigzag_i32(self.read_varint(32)? as u32))
        }
        fn deserialize_i64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_i64(unzigzag_i64(self.read_varint(64)? as u64))
        }
        fn deserialize_u8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_u8(self.read_u8()?)
        }
        fn deserialize_u16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_u16(self.read_varint(16)? as u16)
        }
        fn deserialize_u32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_u32(self.read_varint(32)? as u32)
        }
        fn deserialize_u64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_u64(self.read_varint(64)? as u64)
        }
        fn deserialize_f32<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, WireError> {
            Err(WireError("floats forbidden".into()))
        }
        fn deserialize_f64<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, WireError> {
            Err(WireError("floats forbidden".into()))
        }
        fn deserialize_char<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, WireError> {
            Err(WireError("char unsupported".into()))
        }
        fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            let len = self.read_varint(64)? as usize;
            if self.input.len() < len {
                return Err(WireError("unexpected EOF in str".into()));
            }
            let (slice, rest) = self.input.split_at(len);
            self.input = rest;
            let s = std::str::from_utf8(slice).map_err(|_| WireError("invalid utf8".into()))?;
            v.visit_borrowed_str(s)
        }
        fn deserialize_string<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            self.deserialize_str(v)
        }
        fn deserialize_bytes<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            let len = self.read_varint(64)? as usize;
            if self.input.len() < len {
                return Err(WireError("unexpected EOF in bytes".into()));
            }
            let (slice, rest) = self.input.split_at(len);
            self.input = rest;
            v.visit_borrowed_bytes(slice)
        }
        fn deserialize_byte_buf<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            self.deserialize_bytes(v)
        }
        fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            match self.read_u8()? {
                0 => v.visit_none(),
                1 => v.visit_some(self),
                b => Err(WireError(format!("invalid option tag {b}"))),
            }
        }
        fn deserialize_unit<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_unit()
        }
        fn deserialize_unit_struct<V: Visitor<'de>>(
            self,
            _name: &'static str,
            v: V,
        ) -> Result<V::Value, WireError> {
            v.visit_unit()
        }
        fn deserialize_newtype_struct<V: Visitor<'de>>(
            self,
            _name: &'static str,
            v: V,
        ) -> Result<V::Value, WireError> {
            v.visit_newtype_struct(self)
        }
        fn deserialize_seq<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            let len = self.read_varint(64)? as usize;
            v.visit_seq(FixedSeq { de: self, rem: len })
        }
        fn deserialize_tuple<V: Visitor<'de>>(
            self,
            len: usize,
            v: V,
        ) -> Result<V::Value, WireError> {
            v.visit_seq(FixedSeq { de: self, rem: len })
        }
        fn deserialize_tuple_struct<V: Visitor<'de>>(
            self,
            _name: &'static str,
            len: usize,
            v: V,
        ) -> Result<V::Value, WireError> {
            v.visit_seq(FixedSeq { de: self, rem: len })
        }
        fn deserialize_map<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, WireError> {
            Err(WireError("map unsupported".into()))
        }
        fn deserialize_struct<V: Visitor<'de>>(
            self,
            _name: &'static str,
            fields: &'static [&'static str],
            v: V,
        ) -> Result<V::Value, WireError> {
            v.visit_seq(FixedSeq {
                de: self,
                rem: fields.len(),
            })
        }
        fn deserialize_enum<V: Visitor<'de>>(
            self,
            _name: &'static str,
            _variants: &'static [&'static str],
            v: V,
        ) -> Result<V::Value, WireError> {
            v.visit_enum(EnumReader { de: self })
        }
        fn deserialize_identifier<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            self.deserialize_u32(v)
        }
        fn deserialize_ignored_any<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, WireError> {
            Err(WireError("ignored_any unsupported".into()))
        }
    }

    struct FixedSeq<'a, 'de> {
        de: &'a mut PostcardDeserializer<'de>,
        rem: usize,
    }

    impl<'de> SeqAccess<'de> for FixedSeq<'_, 'de> {
        type Error = WireError;
        fn next_element_seed<T: DeserializeSeed<'de>>(
            &mut self,
            seed: T,
        ) -> Result<Option<T::Value>, WireError> {
            if self.rem == 0 {
                return Ok(None);
            }
            self.rem -= 1;
            seed.deserialize(&mut *self.de).map(Some)
        }
    }

    struct EnumReader<'a, 'de> {
        de: &'a mut PostcardDeserializer<'de>,
    }

    impl<'de> EnumAccess<'de> for EnumReader<'_, 'de> {
        type Error = WireError;
        type Variant = Self;
        fn variant_seed<V: DeserializeSeed<'de>>(
            self,
            seed: V,
        ) -> Result<(V::Value, Self::Variant), WireError> {
            let val = seed.deserialize(&mut *self.de)?;
            Ok((val, self))
        }
    }

    impl<'de> VariantAccess<'de> for EnumReader<'_, 'de> {
        type Error = WireError;
        fn unit_variant(self) -> Result<(), WireError> {
            Ok(())
        }
        fn newtype_variant_seed<T: DeserializeSeed<'de>>(
            self,
            seed: T,
        ) -> Result<T::Value, WireError> {
            seed.deserialize(&mut *self.de)
        }
        fn tuple_variant<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, WireError> {
            v.visit_seq(FixedSeq {
                de: self.de,
                rem: len,
            })
        }
        fn struct_variant<V: Visitor<'de>>(
            self,
            fields: &'static [&'static str],
            v: V,
        ) -> Result<V::Value, WireError> {
            v.visit_seq(FixedSeq {
                de: self.de,
                rem: fields.len(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap::allocated;
    use proptest::prelude::*;

    fn valid_three_clues() -> Vec<ClueSpec> {
        vec![
            ClueSpec {
                id: ClueId(1),
                channel: ClueChannel::Dialogue,
                fact_id: FactId(101),
                prerequisite: None,
                unlocks_twist: true,
            },
            ClueSpec {
                id: ClueId(2),
                channel: ClueChannel::CraftInspection,
                fact_id: FactId(102),
                prerequisite: None,
                unlocks_twist: true,
            },
            ClueSpec {
                id: ClueId(3),
                channel: ClueChannel::EnvironmentObservation,
                fact_id: FactId(103),
                prerequisite: None,
                unlocks_twist: true,
            },
        ]
    }

    #[test]
    fn starting_an_arc_validates_its_clue_graph_once() {
        let start = |clues| ActiveArc::start(1, [0, 0], 4, clues, ResolutionPath::ALL_MASK, 2, &[]);
        let before = GRAPH_VALIDATIONS.get();
        let arc = start(valid_three_clues()).unwrap();
        assert_eq!(GRAPH_VALIDATIONS.get() - before, 1);
        assert_eq!(
            arc.validate(),
            validate_three_clue_graph(&valid_three_clues())
        );

        // Each rejected graph fails the same way when started, held or decoded.
        let change = |edit: fn(&mut Vec<ClueSpec>)| {
            let mut clues = valid_three_clues();
            edit(&mut clues);
            clues
        };
        let invalid = [
            (change(|c| c.clear()), ArcError::EmptyClueGraph),
            (
                change(|c| c[1].id = ClueId(1)),
                ArcError::DuplicateClueId(ClueId(1)),
            ),
            (
                change(|c| c[0].prerequisite = Some(ClueId(1))),
                ArcError::PrerequisiteCycle(ClueId(1)),
            ),
            (
                change(|c| {
                    c[0].prerequisite = Some(ClueId(2));
                    c[1].prerequisite = Some(ClueId(1));
                }),
                ArcError::PrerequisiteCycle(ClueId(1)),
            ),
            (
                change(|c| c[2].prerequisite = Some(ClueId(9))),
                ArcError::UnknownPrerequisite {
                    clue: ClueId(3),
                    prerequisite: ClueId(9),
                },
            ),
            (
                change(|c| c[2].prerequisite = Some(ClueId(1))),
                ArcError::InsufficientIndependentTwistClues {
                    found: 2,
                    required: MIN_TWIST_CLUES,
                },
            ),
        ];
        for (clues, error) in invalid {
            assert_eq!(validate_three_clue_graph(&clues), Err(error));
            assert_eq!(start(clues.clone()), Err(error));
            let mut held = arc.clone();
            held.clues = clues;
            assert_eq!(held.validate(), Err(error));
            let json = serde_json::to_string(&held).unwrap();
            assert_eq!(ActiveArc::from_json(&json), Err(error));
        }

        // The checks ahead of the graph still answer first.
        let cyclic = change(|c| c[0].prerequisite = Some(ClueId(1)));
        assert_eq!(
            ActiveArc::start(0, [0, 0], 4, cyclic.clone(), 0, 2, &[]),
            Err(ArcError::ZeroArcId)
        );
        assert_eq!(
            ActiveArc::start(1, [0, 0], 4, cyclic, 0, 2, &[]),
            Err(ArcError::NoPeacefulResolutionPaths)
        );
    }

    #[test]
    fn three_clue_validator_enforces_independence_channels_and_acyclicity() {
        let report = validate_three_clue_graph(&valid_three_clues()).unwrap();
        assert_eq!(report.total_clues, 3);
        assert_eq!(report.independent_twist_clues, 3);
        assert_eq!(report.distinct_twist_channels, 3);

        // Fewer than 3 clues rejected.
        assert_eq!(
            validate_three_clue_graph(&valid_three_clues()[..2]),
            Err(ArcError::InsufficientIndependentTwistClues {
                found: 2,
                required: MIN_TWIST_CLUES,
            })
        );

        // 3 twist clues sharing a single root bottleneck are NOT independent -> rejected.
        let bottleneck = vec![
            ClueSpec {
                id: ClueId(1),
                channel: ClueChannel::Dialogue,
                fact_id: FactId(1),
                prerequisite: None,
                unlocks_twist: true,
            },
            ClueSpec {
                id: ClueId(2),
                channel: ClueChannel::CraftInspection,
                fact_id: FactId(2),
                prerequisite: Some(ClueId(1)),
                unlocks_twist: true,
            },
            ClueSpec {
                id: ClueId(3),
                channel: ClueChannel::BroadsheetNotice,
                fact_id: FactId(3),
                prerequisite: Some(ClueId(1)),
                unlocks_twist: true,
            },
        ];
        assert_eq!(
            validate_three_clue_graph(&bottleneck),
            Err(ArcError::InsufficientIndependentTwistClues {
                found: 1,
                required: MIN_TWIST_CLUES,
            })
        );

        // 3 independent clues on only 1 channel -> rejected.
        let single_channel = vec![
            ClueSpec {
                id: ClueId(1),
                channel: ClueChannel::Dialogue,
                fact_id: FactId(1),
                prerequisite: None,
                unlocks_twist: true,
            },
            ClueSpec {
                id: ClueId(2),
                channel: ClueChannel::Dialogue,
                fact_id: FactId(2),
                prerequisite: None,
                unlocks_twist: true,
            },
            ClueSpec {
                id: ClueId(3),
                channel: ClueChannel::Dialogue,
                fact_id: FactId(3),
                prerequisite: None,
                unlocks_twist: true,
            },
        ];
        assert_eq!(
            validate_three_clue_graph(&single_channel),
            Err(ArcError::InsufficientTwistChannels {
                found: 1,
                required: MIN_TWIST_CHANNELS,
            })
        );

        // Prerequisite cycle rejected.
        let cyclic = vec![
            ClueSpec {
                id: ClueId(1),
                channel: ClueChannel::Dialogue,
                fact_id: FactId(1),
                prerequisite: Some(ClueId(2)),
                unlocks_twist: true,
            },
            ClueSpec {
                id: ClueId(2),
                channel: ClueChannel::CraftInspection,
                fact_id: FactId(2),
                prerequisite: Some(ClueId(1)),
                unlocks_twist: true,
            },
            ClueSpec {
                id: ClueId(3),
                channel: ClueChannel::BroadsheetNotice,
                fact_id: FactId(3),
                prerequisite: None,
                unlocks_twist: true,
            },
        ];
        assert!(matches!(
            validate_three_clue_graph(&cyclic),
            Err(ArcError::PrerequisiteCycle(_))
        ));

        // Zero heap allocations inside validate_three_clue_graph.
        let clues = valid_three_clues();
        let (res, alloc) = allocated(|| validate_three_clue_graph(&clues));
        assert!(res.is_ok());
        assert_eq!(alloc.calls, 0);
        assert_eq!(alloc.bytes, 0);
    }

    #[test]
    fn kishotenketsu_lifecycle_peaceful_resolution_and_fact_guard() {
        let paths = ResolutionPath::Craft.bit()
            | ResolutionPath::Dialogue.bit()
            | ResolutionPath::Observation.bit();
        let mut arc =
            ActiveArc::start(7, [1, -2], 3, valid_three_clues(), paths, 1, &[FactId(200)]).unwrap();

        // Cannot skip directly from Ki to Ten or Ketsu.
        assert_eq!(
            arc.advance_to_ten(3),
            Err(ArcError::InvalidPhaseTransition {
                from: ArcPhase::Ki,
                to: ArcPhase::Ten,
            })
        );
        assert_eq!(
            arc.resolve(ResolutionPath::Craft, 3),
            Err(ArcError::InvalidPhaseTransition {
                from: ArcPhase::Ki,
                to: ArcPhase::Ketsu,
            })
        );

        arc.advance_to_sho(4).unwrap();
        // Cannot enter Ten with 0 discovered clues.
        assert_eq!(
            arc.advance_to_ten(4),
            Err(ArcError::InsufficientDiscoveredClues {
                discovered: 0,
                required: 1,
            })
        );

        // Discovering any 1 of the 3 independent clues unlocks Ten (no soft-lock if 2 are missed).
        assert_eq!(arc.discover_clue(ClueId(2), 5), Ok(true));
        assert_eq!(arc.discover_clue(ClueId(2), 5), Ok(false));
        arc.advance_to_ten(5).unwrap();
        assert_eq!(arc.phase, ArcPhase::Ten);

        // Closed-world fact ledger accepts permitted facts and rejects fabricated ones.
        assert!(arc.verify_cited_facts(&[FactId(101), FactId(200)]).is_ok());
        assert_eq!(
            arc.verify_cited_facts(&[FactId(101), FactId(999)]),
            Err(ArcError::UncitedOrFabricatedFact(FactId(999)))
        );

        // Disallowed peaceful path rejected; enabled peaceful path resolves cleanly at Ketsu.
        assert_eq!(
            arc.resolve(ResolutionPath::SharedTea, 6),
            Err(ArcError::DisallowedResolutionPath(
                ResolutionPath::SharedTea
            ))
        );
        assert_eq!(
            arc.resolve(ResolutionPath::Craft, 6),
            Ok(ArcOutcome::Resolved(ResolutionPath::Craft))
        );
        assert_eq!(arc.phase, ArcPhase::Ketsu);
        assert!(arc.validate().is_ok());
    }

    #[test]
    fn fast_forward_zero_to_thirty_days_produces_zero_failure_states() {
        for days in 0u64..=30 {
            let mut arc = ActiveArc::start(
                10,
                [0, 0],
                1,
                valid_three_clues(),
                ResolutionPath::ALL_MASK,
                1,
                &[],
            )
            .unwrap();
            arc.advance_to_sho(1).unwrap();
            let outcome = arc.fast_forward_days(days);
            assert!(arc.validate().is_ok());
            if days < GENTLE_SETTLE_DAYS {
                assert_eq!(outcome, ArcOutcome::InProgress);
                assert_eq!(arc.phase, ArcPhase::Sho);
            } else {
                assert_eq!(outcome, ArcOutcome::GentlyConcluded);
                assert_eq!(arc.phase, ArcPhase::Ketsu);
            }
        }
    }

    fn worst_case_max_capacity_clues() -> (Vec<ClueSpec>, Vec<FactId>) {
        // Worst-case valid max-capacity graph: 3 independent twist roots
        // (longest two distinct channel names: BroadsheetNotice + 2x
        // EnvironmentObservation) + 9 non-twist dependents (prerequisite: Some,
        // unlocks_twist: false -> longer JSON than null/true) + 32 5-digit facts.
        let mut clues = Vec::with_capacity(MAX_ARC_CLUES);
        for i in 1u16..=(MAX_ARC_CLUES as u16) {
            let is_root = i <= 3;
            let channel = if i == 1 {
                ClueChannel::BroadsheetNotice
            } else {
                ClueChannel::EnvironmentObservation
            };
            clues.push(ClueSpec {
                id: ClueId(65_500 + i),
                channel,
                fact_id: FactId(65_500 + i),
                prerequisite: if is_root {
                    None
                } else {
                    Some(ClueId(65_501 + ((i - 4) % 3)))
                },
                unlocks_twist: is_root,
            });
        }
        let extra_facts: Vec<FactId> = (65_513u16..65_533u16).map(FactId).collect();
        (clues, extra_facts)
    }

    #[test]
    fn memory_budget_active_under_1720_bytes_and_zero_bytes_idle() {
        let (max_clues, extra_facts) = worst_case_max_capacity_clues();

        // 1. Worst-case max-capacity Ki arc (3 roots + 9 non-twist dependents + 32 extreme-scalar facts).
        let ki_arc = ActiveArc::start(
            u32::MAX,
            [i32::MIN, i32::MIN],
            u64::MAX,
            max_clues,
            ResolutionPath::ALL_MASK,
            3,
            &extra_facts,
        )
        .unwrap();
        assert_eq!(ki_arc.clues.len(), MAX_ARC_CLUES);
        assert_eq!(ki_arc.permitted_facts.len(), MAX_PERMITTED_FACTS);
        assert_eq!(ki_arc.phase, ArcPhase::Ki);

        let ki_bin = postcard_wire::to_allocvec(&ki_arc).unwrap();
        assert!(
            ki_bin.len() <= MAX_ACTIVE_ARC_BYTES,
            "worst-case Ki postcard {} > {}",
            ki_bin.len(),
            MAX_ACTIVE_ARC_BYTES
        );
        assert_eq!(
            postcard_wire::from_bytes::<ActiveArc>(&ki_bin).unwrap(),
            ki_arc
        );

        let ki_json = serde_json::to_string(&ki_arc).unwrap();
        assert!(
            ki_json.len() <= MAX_ACTIVE_ARC_BYTES,
            "worst-case Ki JSON {} > {}",
            ki_json.len(),
            MAX_ACTIVE_ARC_BYTES
        );
        assert_eq!(ActiveArc::from_json(&ki_json).unwrap(), ki_arc);
        assert_eq!(serde_json::from_str::<ActiveArc>(&ki_json).unwrap(), ki_arc);

        // 2. Worst-case max-capacity resolved Ketsu arc (all 12 clues discovered, longest ResolutionPath).
        let mut ketsu_arc = ki_arc.clone();
        ketsu_arc.advance_to_sho(u64::MAX).unwrap();
        for clue_idx in 1u16..=(MAX_ARC_CLUES as u16) {
            assert_eq!(
                ketsu_arc.discover_clue(ClueId(65_500 + clue_idx), u64::MAX),
                Ok(true)
            );
        }
        assert_eq!(ketsu_arc.discovered_mask, (1u16 << MAX_ARC_CLUES) - 1);
        ketsu_arc.advance_to_ten(u64::MAX).unwrap();
        assert_eq!(
            ketsu_arc.resolve(ResolutionPath::Observation, u64::MAX),
            Ok(ArcOutcome::Resolved(ResolutionPath::Observation))
        );
        assert_eq!(ketsu_arc.phase, ArcPhase::Ketsu);

        let ketsu_bin = postcard_wire::to_allocvec(&ketsu_arc).unwrap();
        assert!(
            ketsu_bin.len() <= MAX_ACTIVE_ARC_BYTES,
            "worst-case Ketsu postcard {} > {}",
            ketsu_bin.len(),
            MAX_ACTIVE_ARC_BYTES
        );
        assert_eq!(
            postcard_wire::from_bytes::<ActiveArc>(&ketsu_bin).unwrap(),
            ketsu_arc
        );

        let ketsu_json = serde_json::to_string(&ketsu_arc).unwrap();
        assert!(
            ketsu_json.len() <= MAX_ACTIVE_ARC_BYTES,
            "worst-case Ketsu JSON {} > {}",
            ketsu_json.len(),
            MAX_ACTIVE_ARC_BYTES
        );
        assert_eq!(ActiveArc::from_json(&ketsu_json).unwrap(), ketsu_arc);
        assert_eq!(
            serde_json::from_str::<ActiveArc>(&ketsu_json).unwrap(),
            ketsu_arc
        );

        // Idle RegionArcSlot: 0 B heap allocation and 0 B omitted parent JSON delta.
        let (idle, idle_alloc) = allocated(RegionArcSlot::idle);
        assert!(idle.is_idle());
        assert_eq!(idle_alloc.calls, 0);
        assert_eq!(idle_alloc.bytes, 0);
        assert_eq!(serde_json::to_string(&idle).unwrap(), "{}");

        #[derive(Serialize, Deserialize, PartialEq, Eq, Debug)]
        #[serde(deny_unknown_fields)]
        struct MockRegionSave {
            tick: u64,
            #[serde(default, skip_serializing_if = "RegionArcSlot::is_idle")]
            arc: RegionArcSlot,
        }
        let baseline = r#"{"tick":42}"#;
        let save_idle = MockRegionSave {
            tick: 42,
            arc: RegionArcSlot::idle(),
        };
        let idle_json = serde_json::to_string(&save_idle).unwrap();
        assert_eq!(idle_json, baseline);
        assert_eq!(idle_json.len() - baseline.len(), 0);
        assert_eq!(
            serde_json::from_str::<MockRegionSave>(&idle_json).unwrap(),
            save_idle
        );

        // Positional binary and JSON round-trip for both idle and worst-case active RegionArcSlot.
        let idle_bin = postcard_wire::to_allocvec(&idle).unwrap();
        assert_eq!(
            postcard_wire::from_bytes::<RegionArcSlot>(&idle_bin).unwrap(),
            idle
        );
        let mut active_slot = RegionArcSlot::idle();
        active_slot.set_active(ketsu_arc).unwrap();
        let active_slot_json = serde_json::to_string(&active_slot).unwrap();
        assert!(active_slot_json.len() <= MAX_ACTIVE_ARC_BYTES);
        assert_eq!(
            serde_json::from_str::<RegionArcSlot>(&active_slot_json).unwrap(),
            active_slot
        );
        let active_bin = postcard_wire::to_allocvec(&active_slot).unwrap();
        assert!(active_bin.len() <= MAX_ACTIVE_ARC_BYTES);
        assert_eq!(
            postcard_wire::from_bytes::<RegionArcSlot>(&active_bin).unwrap(),
            active_slot
        );
    }

    #[test]
    fn decode_validation_rejects_unknown_fields_and_invalid_phase_clue_states() {
        #[derive(Debug, Deserialize)]
        #[serde(deny_unknown_fields)]
        struct ParentSave {
            slot: RegionArcSlot,
        }

        let arc = ActiveArc::start(
            3,
            [0, 0],
            1,
            valid_three_clues(),
            ResolutionPath::ALL_MASK,
            1,
            &[],
        )
        .unwrap();
        let json = serde_json::to_string(&arc).unwrap();
        let valid_parent: ParentSave =
            serde_json::from_str(&format!(r#"{{"slot":{{"active":{json}}}}}"#)).unwrap();
        assert_eq!(valid_parent.slot.active(), Some(&arc));

        // Unknown field rejected by #[serde(deny_unknown_fields)] on RawActiveArc and RawRegionArcSlot.
        let with_extra = json.replace('}', r#","combat_boss":true}"#);
        assert_eq!(
            ActiveArc::from_json(&with_extra),
            Err(ArcError::MalformedJson)
        );
        assert!(serde_json::from_str::<ActiveArc>(&with_extra).is_err());
        assert!(serde_json::from_str::<RegionArcSlot>(r#"{"extra":true}"#).is_err());

        // Tampering phase to Ten with 0 discovered clues rejected everywhere (from_json + direct Deserialize + parent).
        let invalid_ten = json.replace(r#""p":"Ki""#, r#""p":"Ten""#);
        assert_eq!(
            ActiveArc::from_json(&invalid_ten),
            Err(ArcError::InsufficientDiscoveredClues {
                discovered: 0,
                required: 1,
            })
        );
        assert!(serde_json::from_str::<ActiveArc>(&invalid_ten).is_err());
        assert!(
            serde_json::from_str::<RegionArcSlot>(&format!(r#"{{"active":{invalid_ten}}}"#))
                .is_err()
        );
        assert!(
            serde_json::from_str::<ParentSave>(&format!(
                r#"{{"slot":{{"active":{invalid_ten}}}}}"#
            ))
            .is_err()
        );

        // Tampering phase to Ketsu while still InProgress rejected everywhere.
        let invalid_ketsu = json.replace(r#""p":"Ki""#, r#""p":"Ketsu""#);
        assert_eq!(
            ActiveArc::from_json(&invalid_ketsu),
            Err(ArcError::InconsistentPhaseOutcome {
                phase: ArcPhase::Ketsu,
                outcome: ArcOutcome::InProgress,
            })
        );
        assert!(serde_json::from_str::<ActiveArc>(&invalid_ketsu).is_err());

        // Finding 2: Ketsu + Resolved with 0 discovered clues MUST be rejected across validate, from_json,
        // direct serde_json::from_str, RegionArcSlot, ParentSave, and postcard!
        let ketsu_resolved_zero_clues = json
            .replace(r#""p":"Ki""#, r#""p":"Ketsu""#)
            .replace(r#""o":"InProgress""#, r#""o":{"Resolved":"Craft"}"#);
        assert_eq!(
            ActiveArc::from_json(&ketsu_resolved_zero_clues),
            Err(ArcError::InsufficientDiscoveredClues {
                discovered: 0,
                required: 1,
            })
        );
        assert!(serde_json::from_str::<ActiveArc>(&ketsu_resolved_zero_clues).is_err());
        assert!(
            serde_json::from_str::<RegionArcSlot>(&format!(
                r#"{{"active":{ketsu_resolved_zero_clues}}}"#
            ))
            .is_err()
        );
        assert!(
            serde_json::from_str::<ParentSave>(&format!(
                r#"{{"slot":{{"active":{ketsu_resolved_zero_clues}}}}}"#
            ))
            .is_err()
        );

        let mut bad_resolved_bin_arc = arc.clone();
        bad_resolved_bin_arc.phase = ArcPhase::Ketsu;
        bad_resolved_bin_arc.outcome = ArcOutcome::Resolved(ResolutionPath::Craft);
        assert_eq!(
            bad_resolved_bin_arc.validate(),
            Err(ArcError::InsufficientDiscoveredClues {
                discovered: 0,
                required: 1,
            })
        );
        let bad_resolved_bin = postcard_wire::to_allocvec(&bad_resolved_bin_arc).unwrap();
        assert!(postcard_wire::from_bytes::<ActiveArc>(&bad_resolved_bin).is_err());

        // Threshold = 3: Ketsu + Resolved with only 2 discovered twist clues is also rejected.
        let mut threshold3 = ActiveArc::start(
            4,
            [0, 0],
            1,
            valid_three_clues(),
            ResolutionPath::ALL_MASK,
            3,
            &[],
        )
        .unwrap();
        threshold3.advance_to_sho(1).unwrap();
        threshold3.discover_clue(ClueId(1), 1).unwrap();
        threshold3.discover_clue(ClueId(2), 1).unwrap();
        threshold3.phase = ArcPhase::Ketsu;
        threshold3.outcome = ArcOutcome::Resolved(ResolutionPath::Dialogue);
        assert_eq!(
            threshold3.validate(),
            Err(ArcError::InsufficientDiscoveredClues {
                discovered: 2,
                required: 3,
            })
        );
        let threshold3_json = serde_json::to_string(&threshold3).unwrap();
        assert_eq!(
            ActiveArc::from_json(&threshold3_json),
            Err(ArcError::InsufficientDiscoveredClues {
                discovered: 2,
                required: 3,
            })
        );
        assert!(serde_json::from_str::<ActiveArc>(&threshold3_json).is_err());

        // Gentle/dormant conclusions (Ketsu + GentlyConcluded) STILL succeed with 0 discovered clues.
        let ketsu_gentle_zero_clues = json
            .replace(r#""p":"Ki""#, r#""p":"Ketsu""#)
            .replace(r#""o":"InProgress""#, r#""o":"GentlyConcluded""#);
        let decoded_gentle = ActiveArc::from_json(&ketsu_gentle_zero_clues).unwrap();
        assert_eq!(decoded_gentle.phase, ArcPhase::Ketsu);
        assert_eq!(decoded_gentle.outcome, ArcOutcome::GentlyConcluded);
        assert_eq!(decoded_gentle.discovered_clue_count(), 0);
        assert_eq!(
            serde_json::from_str::<ActiveArc>(&ketsu_gentle_zero_clues).unwrap(),
            decoded_gentle
        );

        // Out-of-range discovered_mask bit rejected directly too.
        let invalid_mask = json.replace(r#""dm":0"#, r#""dm":64"#);
        assert_eq!(
            ActiveArc::from_json(&invalid_mask),
            Err(ArcError::InvalidDiscoveredMask(64))
        );
        assert!(serde_json::from_str::<ActiveArc>(&invalid_mask).is_err());
    }

    proptest! {
        #[test]
        fn active_arc_always_fits_1720_byte_budget_and_roundtrips(
            arc_id in 1u32..=u32::MAX,
            rx in any::<i32>(),
            rz in any::<i32>(),
            started_day in 0u64..=100_000,
            clue_count in MIN_TWIST_CLUES..=MAX_ARC_CLUES,
            path_bits in 1u8..=ResolutionPath::ALL_MASK,
            threshold in 1u8..=3u8,
            extra_days in 0u64..=30,
        ) {
            let mut clues = Vec::with_capacity(clue_count);
            for idx in 0..clue_count {
                let channel = match idx % 5 {
                    0 => ClueChannel::Dialogue,
                    1 => ClueChannel::CraftInspection,
                    2 => ClueChannel::EnvironmentObservation,
                    3 => ClueChannel::BroadsheetNotice,
                    _ => ClueChannel::ResidentMemory,
                };
                clues.push(ClueSpec {
                    id: ClueId((idx + 1) as u16),
                    channel,
                    fact_id: FactId((idx + 10) as u16),
                    prerequisite: None,
                    unlocks_twist: true,
                });
            }
            let mut arc = ActiveArc::start(
                arc_id,
                [rx, rz],
                started_day,
                clues,
                path_bits,
                threshold,
                &[],
            )
            .unwrap();
            arc.advance_to_sho(started_day).unwrap();
            for i in 1..=threshold {
                arc.discover_clue(ClueId(u16::from(i)), started_day).unwrap();
            }
            arc.advance_to_ten(started_day).unwrap();
            let _ = arc.fast_forward_days(extra_days);
            prop_assert!(arc.validate().is_ok());

            let bin = postcard_wire::to_allocvec(&arc).unwrap();
            prop_assert!(bin.len() <= MAX_ACTIVE_ARC_BYTES);
            prop_assert_eq!(postcard_wire::from_bytes::<ActiveArc>(&bin).unwrap(), arc.clone());

            let json = serde_json::to_string(&arc).unwrap();
            prop_assert!(json.len() <= MAX_ACTIVE_ARC_BYTES);
            prop_assert_eq!(ActiveArc::from_json(&json).unwrap(), arc);
        }
    }
}
