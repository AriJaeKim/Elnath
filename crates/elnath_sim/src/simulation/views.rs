//! Composed owner-scoped and region-scoped read views for Wave 1 `N0` netcode wiring.
//!
//! Every view type here serializes all fields unconditionally so positional
//! binary codecs (`postcard`) and JSON round-trip cleanly.
use super::{
    civics::{self, CivicsView},
    duels::{self, DuelsView},
    mastery::{self, MasteryView},
    melee::{self, FighterView},
    plots::{self, PlotsView},
    progression::{self, ProgressionView},
    techniques::{self, TechniqueBeltView},
    wilds::{self, WildsView},
    *,
};

/// Owning actor's mastery, progression, fighter, and technique-belt view.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerMastery {
    pub progression: ProgressionView,
    pub mastery: MasteryView,
    pub fighter: FighterView,
    pub belt: TechniqueBeltView,
}

/// Public living-region board composed from per-feature views.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionBoard {
    pub living_rev: u8,
    pub wilds: WildsView,
    pub plots: PlotsView,
    pub civics: CivicsView,
    pub duels: DuelsView,
}

impl Simulation {
    /// Compose the owning actor's [`OwnerMastery`] snapshot from per-feature views.
    pub fn owner_mastery(&self, slot: usize) -> Option<OwnerMastery> {
        let actor = self.state.actors.get(slot)?;
        let crafter = self.state.crafters.get(slot)?;
        let in_sanctuary = self.in_sanctuary(xz(actor.position));
        Some(OwnerMastery {
            progression: progression::view(crafter),
            mastery: mastery::view(crafter),
            fighter: melee::view(crafter, in_sanctuary),
            belt: techniques::view(crafter),
        })
    }

    /// Compose the public [`RegionBoard`] snapshot from per-feature views.
    pub fn region_board(&self) -> RegionBoard {
        let mut board = RegionBoard::default();
        self.region_board_into(&mut board);
        board
    }

    /// Replace a public board snapshot, reusing its buffers across publications.
    pub fn region_board_into(&self, out: &mut RegionBoard) {
        let living = &self.state.living;
        out.living_rev = living.rev;
        wilds::view_into(&living.wilds, &mut out.wilds);
        plots::view_into(&living.plots, &mut out.plots);
        civics::view_into(&living.civics, self.clock().day, &mut out.civics);
        duels::view_into(&living.duels, &mut out.duels);
    }
}

/// Check that `view(count)` decodes from postcard and JSON with `cap` entries
/// in its list, and is refused with one more.
#[cfg(test)]
pub(super) fn assert_list_cap<V>(cap: usize, view: impl Fn(usize) -> V)
where
    V: Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    use crate::arc::postcard_wire::{from_bytes, to_allocvec};
    let (full, over) = (view(cap), view(cap + 1));
    assert_eq!(from_bytes::<V>(&to_allocvec(&full).unwrap()).unwrap(), full);
    let json = serde_json::to_string(&full).unwrap();
    assert_eq!(serde_json::from_str::<V>(&json).unwrap(), full);

    let postcard = from_bytes::<V>(&to_allocvec(&over).unwrap()).unwrap_err();
    let json = serde_json::from_str::<V>(&serde_json::to_string(&over).unwrap()).unwrap_err();
    for error in [postcard.to_string(), json.to_string()] {
        assert!(error.contains(&format!("at most {cap} entries")), "{error}");
    }
}
