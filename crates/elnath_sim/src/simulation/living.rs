//! Living-region state container and midnight hook coordinator.
use super::{
    Fragment,
    civics::{self, Civics},
    duels::Duels,
    plots::{self, Plots},
    wilds::{self, Wilds},
};
use serde::{Deserialize, Serialize};

/// Current opt-in living-world revision (`0` = legacy/untouched behaviour).
pub const LIVING_REV: u8 = 1;

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

/// Optional living-world subsystems attached to one region.
///
/// Omitted completely from checkpoints and atlas deltas while [`Self::is_empty`]
/// is true so legacy and non-opted-in saves add zero bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LivingRegion {
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub rev: u8,
    #[serde(default, skip_serializing_if = "Wilds::is_empty")]
    pub wilds: Wilds,
    #[serde(default, skip_serializing_if = "Plots::is_empty")]
    pub plots: Plots,
    #[serde(default, skip_serializing_if = "Civics::is_empty")]
    pub civics: Civics,
    #[serde(default, skip_serializing_if = "Duels::is_empty")]
    pub duels: Duels,
}

impl LivingRegion {
    pub fn is_empty(&self) -> bool {
        self.rev == 0 && !self.is_populated()
    }

    /// Whether any subsystem holds state, whatever the revision.
    pub(crate) fn is_populated(&self) -> bool {
        !self.wilds.is_empty()
            || !self.plots.is_empty()
            || !self.civics.is_empty()
            || !self.duels.is_empty()
    }

    /// Nothing populates a subsystem at revision 0, so such state is forged.
    pub fn valid(&self, actors: usize, tick: u64, day: u64) -> bool {
        self.rev <= LIVING_REV
            && (self.rev != 0 || !self.is_populated())
            && self.wilds.valid(actors, day)
            && self.plots.valid(actors, day)
            && self.civics.valid(actors, day)
            && self.duels.valid(actors, tick)
    }
}

/// Midnight hook called from both [`super::Simulation::step_with_decisions`]
/// and [`super::Simulation::fast_forward`] on every [`crate::DAY_TICKS`] boundary.
pub(super) fn midnight(
    region: &mut LivingRegion,
    encoded: &mut Fragment,
    clock: &super::WorldClock,
    hydrology: plots::MidnightHydrology<'_>,
) {
    let day = clock.day;
    let mut changed = false;
    changed |= wilds::midnight(&mut region.wilds, day);
    changed |= plots::midnight(&mut region.plots, clock, hydrology);
    changed |= civics::midnight(&mut region.civics, day);
    if changed {
        encoded.clear();
    }
}
