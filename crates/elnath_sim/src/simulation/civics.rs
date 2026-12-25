//! Civics seam: noticeboard cards, Kawaraban broadsheets, and Kishōtenketsu story arcs.
use super::*;
use crate::arc::{ArcOutcome, ArcPhase, ClueId, RegionArcSlot, ResolutionPath};
use elnath_core::chronicle::{BroadsheetArchive, BroadsheetIssue};
use elnath_core::notice::{MAX_NOTICE_QUANTITY, NoticeBoard, NoticeCard, NoticeKind};

/// Persistent civic state for one region (omitted when empty).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Civics {
    #[serde(default, skip_serializing_if = "NoticeBoard::is_empty")]
    pub notices: NoticeBoard,
    #[serde(default, skip_serializing_if = "BroadsheetArchive::is_empty")]
    pub broadsheets: BroadsheetArchive,
    #[serde(default, skip_serializing_if = "RegionArcSlot::is_idle")]
    pub arc: RegionArcSlot,
}

impl Civics {
    pub fn is_empty(&self) -> bool {
        self.notices.is_empty() && self.broadsheets.is_empty() && self.arc.is_idle()
    }

    pub fn valid(&self, day: u64) -> bool {
        if self.notices.validate().is_err()
            || self
                .notices
                .cards()
                .iter()
                .any(|card| card.posted_day > day)
        {
            return false;
        }
        if self.broadsheets.validate().is_err()
            || self
                .broadsheets
                .issues()
                .iter()
                .any(|issue| issue.day > day)
        {
            return false;
        }
        if self.arc.validate().is_err() {
            return false;
        }
        if let Some(active) = self.arc.active()
            && (active.started_day > day || active.last_progress_day > day)
        {
            return false;
        }
        true
    }
}

/// Public civics board summary for Wave 1 `N0` protocol wiring.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CivicsView {
    pub notices: Vec<NoticeCard>,
    pub latest_broadsheet: Option<BroadsheetIssue>,
    pub arc_phase: Option<ArcPhase>,
    pub arc_outcome: Option<ArcOutcome>,
    pub arc_discovered_clues: u16,
}

pub(super) fn check_investigate_clue(
    _sim: &Simulation,
    _actor: usize,
    clue: ClueId,
) -> Result<(), &'static str> {
    if clue.0 == 0 {
        return Err("Invalid clue id");
    }
    Err(NOT_YET_IMPLEMENTED)
}

pub(super) fn check_resolve_arc(
    _sim: &Simulation,
    _actor: usize,
    _path: ResolutionPath,
) -> Result<(), &'static str> {
    Err(NOT_YET_IMPLEMENTED)
}

pub(super) fn check_post_notice(
    _sim: &Simulation,
    _actor: usize,
    kind: NoticeKind,
    _wanted: ItemKind,
    quantity: u8,
    min_quality: u8,
) -> Result<(), &'static str> {
    if min_quality > crate::MAX_QUALITY {
        return Err("Notice quality out of range");
    }
    let valid_qty = if kind.uses_quantity() {
        quantity > 0 && u16::from(quantity) <= MAX_NOTICE_QUANTITY
    } else {
        quantity == 0
    };
    if !valid_qty {
        return Err("Notice quantity out of range");
    }
    Err(NOT_YET_IMPLEMENTED)
}

pub(super) fn apply_investigate_clue(_civics: &mut Civics, _actor: usize, _clue: ClueId) {}

pub(super) fn apply_resolve_arc(_civics: &mut Civics, _actor: usize, _path: ResolutionPath) {}

pub(super) fn apply_post_notice(
    _civics: &mut Civics,
    _actor: usize,
    _kind: NoticeKind,
    _wanted: ItemKind,
    _quantity: u8,
    _min_quality: u8,
) {
}

/// Midnight notice expiry, broadsheet publication, and gentle arc settling hook.
/// Returns `true` if `civics` changed.
pub(super) fn midnight(_civics: &mut Civics, _day: u64) -> bool {
    false
}

pub fn view(civics: &Civics) -> CivicsView {
    let (arc_phase, arc_outcome, arc_discovered_clues) = match civics.arc.active() {
        Some(arc) => (Some(arc.phase), Some(arc.outcome), arc.discovered_mask),
        None => (None, None, 0),
    };
    CivicsView {
        notices: civics.notices.cards().to_vec(),
        latest_broadsheet: civics.broadsheets.latest().copied(),
        arc_phase,
        arc_outcome,
        arc_discovered_clues,
    }
}
