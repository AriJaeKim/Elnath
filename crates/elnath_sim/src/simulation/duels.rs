//! Consensual duels and opt-in frontier PvP seam (`DuelOffer`, `DuelAccept`, `TogglePvp`).
use super::*;

/// Maximum pending duel invitations per region.
pub const MAX_DUEL_OFFERS: usize = 16;
/// Maximum simultaneous active duels per region.
pub const MAX_ACTIVE_DUELS: usize = 16;

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

/// Pending consensual 1v1 duel invitation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuelOfferRecord {
    pub duel_id: u64,
    pub challenger: usize,
    pub opponent: usize,
    pub expires_tick: u64,
}

/// Active mutually accepted 1v1 duel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActiveDuel {
    pub duel_id: u64,
    pub challenger: usize,
    pub opponent: usize,
    pub started_tick: u64,
}

/// Persistent regional duel ledger (omitted when empty).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Duels {
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub next_duel_id: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offers: Vec<DuelOfferRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active: Vec<ActiveDuel>,
}

impl Duels {
    pub fn is_empty(&self) -> bool {
        self.next_duel_id == 0 && self.offers.is_empty() && self.active.is_empty()
    }

    pub fn valid(&self, actors: usize, tick: u64) -> bool {
        if self.offers.len() > MAX_DUEL_OFFERS || self.active.len() > MAX_ACTIVE_DUELS {
            return false;
        }
        let mut seen_ids = [0u64; MAX_DUEL_OFFERS + MAX_ACTIVE_DUELS];
        let mut seen_len = 0usize;
        for offer in &self.offers {
            if offer.duel_id == 0
                || offer.duel_id > self.next_duel_id
                || offer.challenger >= actors
                || offer.opponent >= actors
                || offer.challenger == offer.opponent
                || offer.expires_tick < tick
                || seen_ids[..seen_len].contains(&offer.duel_id)
            {
                return false;
            }
            seen_ids[seen_len] = offer.duel_id;
            seen_len += 1;
        }
        let mut active_actors = [0usize; MAX_ACTIVE_DUELS * 2];
        let mut active_len = 0usize;
        for duel in &self.active {
            if duel.duel_id == 0
                || duel.duel_id > self.next_duel_id
                || duel.challenger >= actors
                || duel.opponent >= actors
                || duel.challenger == duel.opponent
                || duel.started_tick > tick
                || seen_ids[..seen_len].contains(&duel.duel_id)
                || active_actors[..active_len].contains(&duel.challenger)
                || active_actors[..active_len].contains(&duel.opponent)
            {
                return false;
            }
            seen_ids[seen_len] = duel.duel_id;
            seen_len += 1;
            active_actors[active_len] = duel.challenger;
            active_actors[active_len + 1] = duel.opponent;
            active_len += 2;
        }
        true
    }
}

/// Public duel board summary for Wave 1 `N0` protocol wiring.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuelsView {
    #[serde(deserialize_with = "elnath_core::bounded::<_, _, MAX_DUEL_OFFERS>")]
    pub offers: Vec<DuelOfferRecord>,
    #[serde(deserialize_with = "elnath_core::bounded::<_, _, MAX_ACTIVE_DUELS>")]
    pub active: Vec<ActiveDuel>,
}

pub(super) fn check_offer(
    sim: &Simulation,
    actor: usize,
    opponent: usize,
) -> Result<(), &'static str> {
    if opponent >= sim.state.actors.len() || opponent == actor {
        return Err("Invalid duel opponent");
    }
    Err(NOT_YET_IMPLEMENTED)
}

pub(super) fn check_accept(
    sim: &Simulation,
    actor: usize,
    challenger: usize,
    duel_id: u64,
) -> Result<(), &'static str> {
    if challenger >= sim.state.actors.len() || challenger == actor {
        return Err("Invalid duel challenger");
    }
    if duel_id == 0 {
        return Err("Invalid duel id");
    }
    Err(NOT_YET_IMPLEMENTED)
}

pub(super) fn check_toggle_pvp(
    _sim: &Simulation,
    _actor: usize,
    _enabled: bool,
) -> Result<(), &'static str> {
    Err(NOT_YET_IMPLEMENTED)
}

pub(super) fn apply_offer(_duels: &mut Duels, _actor: usize, _opponent: usize) {}

pub(super) fn apply_accept(_duels: &mut Duels, _actor: usize, _challenger: usize, _duel_id: u64) {}

pub(super) fn apply_toggle_pvp(_crafter: &mut Crafter, _enabled: bool) {}

pub(super) fn view_into(duels: &Duels, out: &mut DuelsView) {
    out.offers.clone_from(&duels.offers);
    out.active.clone_from(&duels.active);
}

#[test]
fn a_duels_view_with_more_offers_or_duels_than_a_region_holds_is_refused() {
    let offer = DuelOfferRecord {
        duel_id: 1,
        challenger: 0,
        opponent: 1,
        expires_tick: 1,
    };
    let duel = ActiveDuel {
        duel_id: 1,
        challenger: 0,
        opponent: 1,
        started_tick: 0,
    };
    views::assert_list_cap(MAX_DUEL_OFFERS, |count| DuelsView {
        offers: vec![offer; count],
        ..Default::default()
    });
    views::assert_list_cap(MAX_ACTIVE_DUELS, |count| DuelsView {
        active: vec![duel; count],
        ..Default::default()
    });
}
