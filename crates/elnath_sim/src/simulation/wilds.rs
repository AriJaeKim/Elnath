//! Wilds seam: region ecology stocks and wildlife state deltas.
use super::{sanctuary::Sanctuary, *};
use crate::ecology::RegionEcology;
use crate::pve::{MAX_PACK_SIZE, WildlifeState, WildlifeStateDelta};
use std::collections::BTreeMap;

/// Maximum tracked wildlife creatures per region.
pub const MAX_WILDS_CREATURES: usize = MAX_PACK_SIZE;

/// Persistent wilds state for one region (omitted when empty).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wilds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ecology: Option<RegionEcology>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub wildlife: BTreeMap<u8, WildlifeStateDelta>,
}

impl Wilds {
    pub fn is_empty(&self) -> bool {
        self.ecology.is_none() && self.wildlife.is_empty()
    }

    pub fn valid(&self, actors: usize, day: u64) -> bool {
        if self
            .ecology
            .is_some_and(|e| u64::from(e.last_updated_day) > day)
        {
            return false;
        }
        if self.wildlife.len() > MAX_WILDS_CREATURES {
            return false;
        }
        self.wildlife.iter().all(|(&slot, delta)| {
            usize::from(slot) < MAX_WILDS_CREATURES
                && !delta.is_default()
                && delta.validate().is_ok()
                && delta.target_actor.is_none_or(|a| (a as usize) < actors)
        })
    }
}

/// Postcard-safe wildlife summary entry for [`WildsView`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WildlifeView {
    pub slot: u8,
    pub state: WildlifeState,
    pub threat_level: u16,
    pub target_actor: Option<u32>,
    pub alarm_active: bool,
}

/// Public wilds board summary for Wave 1 `N0` protocol wiring.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WildsView {
    pub ecology: Option<RegionEcology>,
    pub wildlife: Vec<WildlifeView>,
}

/// Per-tick wildlife perception/movement hook (after actor loop, before residents).
pub(super) fn tick(_wilds: &mut Wilds, _actors: &[Body], _sanctuary: &Sanctuary, _tick: u64) {}

/// Midnight ecology advancement hook. Returns `true` if `wilds` changed.
pub(super) fn midnight(_wilds: &mut Wilds, _day: u64) -> bool {
    false
}

pub fn view(wilds: &Wilds) -> WildsView {
    WildsView {
        ecology: wilds.ecology,
        wildlife: wilds
            .wildlife
            .iter()
            .map(|(&slot, delta)| WildlifeView {
                slot,
                state: delta.state,
                threat_level: delta.threat_level,
                target_actor: delta.target_actor,
                alarm_active: delta.alarm_active,
            })
            .collect(),
    }
}
