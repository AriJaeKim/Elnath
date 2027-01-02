//! Civics seam: noticeboard cards, Kawaraban broadsheets, Kishōtenketsu story
//! arcs, and distance-weighted *Omiyage* / *Meibutsu* gift reciprocity.
use super::*;
use crate::arc::{
    ActiveArc, ArcError, ArcOutcome, ArcPhase, ClueChannel, ClueId, ClueSpec, FactId,
    GENTLE_SETTLE_DAYS, RegionArcSlot, ResolutionPath,
};
use crate::chronicle::{
    EditorialDesk, EditorialEvent, MAX_EDITORIAL_CANDIDATES, OmiyageGiftTracker,
    apply_omiyage_bonus,
};
use elnath_core::chronicle::{
    BroadsheetArchive, BroadsheetIssue, BroadsheetTemplate, MeibutsuStamp, OriginBiome,
};
use elnath_core::notice::{
    MAX_NOTICE_PRICE_COINS, MAX_NOTICE_QUANTITY, MAX_NOTICES_PER_REGION, NoticeAuthor, NoticeBoard,
    NoticeCard, NoticeError, NoticeKind,
};
use elnath_core::{Maker, RegionId};
use elnath_worldgen::BiomeKind;
use std::collections::BTreeMap;

/// Default lifetime (in game days) of a player-posted noticeboard card.
pub const DEFAULT_NOTICE_DURATION_DAYS: u64 = 3;
/// Maximum resident slots with persisted *omiyage* history in one region.
const MAX_OMIYAGE_RESIDENTS: usize = 256;
/// Quality points per unit of trust in `Routine::receive` (mirrors `routine.rs`).
const QUALITY_PER_TRUST: u8 = 25;
/// Rejection for [`NoticeKind::Offering`] until escrowed goods can be claimed
/// by a buyer and refunded to the poster's inventory.
const OFFERING_UNAVAILABLE: &str = "Offering notices are not yet available";

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}

/// Reserved poster escrow backing one active player-posted noticeboard card.
///
/// Coins are withdrawn at posting time and released at most once: one share to
/// each fulfiller per unit delivered, and the unpaid remainder back to the
/// poster upon expiry. `coins` always equals
/// [`unpaid_bounty`]`(price_coins, quantity, delivered)`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoticeEscrow {
    pub poster: usize,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub coins: u64,
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub delivered: u16,
}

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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events_today: Vec<EditorialEvent>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub omiyage: BTreeMap<u16, OmiyageGiftTracker>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub notice_escrows: BTreeMap<u64, NoticeEscrow>,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub next_notice_id: u64,
}

impl Civics {
    pub fn is_empty(&self) -> bool {
        self.notices.is_empty()
            && self.broadsheets.is_empty()
            && self.arc.is_idle()
            && self.events_today.is_empty()
            && self.omiyage.is_empty()
            && self.notice_escrows.is_empty()
            && self.next_notice_id == 0
    }

    pub fn valid(&self, actors: usize, day: u64) -> bool {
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
        if self.events_today.len() > MAX_EDITORIAL_CANDIDATES {
            return false;
        }
        for (idx, ev) in self.events_today.iter().enumerate() {
            if ev.event_id == 0 || ev.day > day {
                return false;
            }
            if self.events_today[..idx]
                .iter()
                .any(|prior| prior.event_id == ev.event_id)
            {
                return false;
            }
        }
        if self.omiyage.len() > MAX_OMIYAGE_RESIDENTS
            || self
                .omiyage
                .values()
                .any(|tracker| tracker.is_empty() || !tracker.is_valid())
        {
            return false;
        }
        // A player's card carries the bounty its posting reserved. Every funded
        // card holds exactly one escrow, and the loop below ties every escrow to
        // a card by its author.
        if self.notices.cards().iter().any(|card| {
            matches!(card.author, NoticeAuthor::Player(id)
                if id as usize >= actors || card.price_coins != posted_bounty(card))
                || card.price_coins > 0 && !self.notice_escrows.contains_key(&card.id)
        }) {
            return false;
        }
        for (&notice_id, escrow) in &self.notice_escrows {
            let Some(card) = self.notices.cards().iter().find(|c| c.id == notice_id) else {
                return false;
            };
            if escrow.poster >= actors
                || card.author != NoticeAuthor::Player(escrow.poster as u32)
                || card.price_coins == 0
            {
                return false;
            }
            if card.kind.uses_quantity() {
                if escrow.delivered >= card.quantity {
                    return false;
                }
            } else if escrow.delivered != 0 {
                return false;
            }
            match card.kind {
                NoticeKind::Commission | NoticeKind::ShortageHelp | NoticeKind::MeibutsuWanted => {
                    let unpaid = unpaid_bounty(card.price_coins, card.quantity, escrow.delivered);
                    if escrow.coins != unpaid {
                        return false;
                    }
                }
                // Offerings cannot be posted, so nothing may be held for one.
                NoticeKind::Offering => return false,
                NoticeKind::TeaGathering | NoticeKind::ArcClueLead => {
                    if escrow.coins != 0 {
                        return false;
                    }
                }
            }
        }
        true
    }
}

/// Public civics board summary for Wave 1 `N0` protocol wiring.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CivicsView {
    #[serde(deserialize_with = "elnath_core::bounded::<_, _, MAX_NOTICES_PER_REGION>")]
    pub notices: Vec<NoticeCard>,
    pub latest_broadsheet: Option<BroadsheetIssue>,
    pub arc_phase: Option<ArcPhase>,
    pub arc_outcome: Option<ArcOutcome>,
    pub arc_discovered_clues: u16,
}

/// Pure-integer coin bounty reserved for a player-posted noticeboard card.
pub const fn notice_bounty_coins(
    kind: NoticeKind,
    wanted: ItemKind,
    quantity: u8,
    min_quality: u8,
) -> u64 {
    if kind.forbids_price() || !kind.uses_quantity() || quantity == 0 {
        return 0;
    }
    let base_unit: u64 = match wanted {
        ItemKind::Reed | ItemKind::Clay | ItemKind::Ore | ItemKind::TeaLeaf => 20,
        ItemKind::Pot | ItemKind::Blade | ItemKind::HerbalTonic | ItemKind::WayfarerRation => 50,
    };
    let per_unit = base_unit + (min_quality as u64);
    let total = per_unit.saturating_mul(quantity as u64);
    if total > MAX_NOTICE_PRICE_COINS {
        MAX_NOTICE_PRICE_COINS
    } else {
        total
    }
}

/// The bounty [`notice_bounty_coins`] set when a player posted `card`.
fn posted_bounty(card: &NoticeCard) -> u64 {
    // Posting takes a `u8`, and no valid card asks for more.
    let quantity = u8::try_from(card.quantity).unwrap_or(u8::MAX);
    notice_bounty_coins(card.kind, card.item, quantity, card.min_quality)
}

/// Coins still owed on a `quantity`-unit bounty after `delivered` units.
///
/// Each unit pays an equal floor share and the last `price_coins % quantity`
/// units pay one coin more, so the shares always sum to exactly `price_coins`.
const fn unpaid_bounty(price_coins: u64, quantity: u16, delivered: u16) -> u64 {
    if quantity == 0 {
        return price_coins;
    }
    let units_left = quantity.saturating_sub(delivered) as u64;
    let share = price_coins / quantity as u64;
    let extra = price_coins % quantity as u64;
    let extra_left = if extra < units_left {
        extra
    } else {
        units_left
    };
    share * units_left + extra_left
}

/// Map a region coordinate + world seed to its canonical [`OriginBiome`].
pub fn region_origin_biome(region: RegionId) -> OriginBiome {
    match elnath_worldgen::classify_biome(region.seed, region.x, region.z) {
        BiomeKind::MeadowValley => OriginBiome::MeadowValley,
        BiomeKind::HighlandPine => OriginBiome::HighlandPine,
        BiomeKind::RiversideStone => OriginBiome::RiversideStone,
        BiomeKind::CoastalMist => OriginBiome::CoastalMist,
    }
}

fn item_quality(item: Item) -> u8 {
    item.provenance.map_or(0, |made| made.quality)
}

fn target_meibutsu_biome(wanted: ItemKind, local_biome: OriginBiome) -> OriginBiome {
    if let Some(specialty) = OriginBiome::ALL
        .into_iter()
        .find(|biome| biome.is_specialty(wanted))
    {
        return specialty;
    }
    OriginBiome::ALL
        .into_iter()
        .find(|&biome| biome != local_biome)
        .unwrap_or(OriginBiome::CoastalMist)
}

const fn template_tag(template: BroadsheetTemplate) -> u64 {
    match template {
        BroadsheetTemplate::CraftMasterwork => 1,
        BroadsheetTemplate::ShortageStarted => 2,
        BroadsheetTemplate::ShortageCleared => 3,
        BroadsheetTemplate::DuskGathering => 4,
        BroadsheetTemplate::BridgeRepaired => 5,
        BroadsheetTemplate::MarketRecord => 6,
        BroadsheetTemplate::MeibutsuArrived => 7,
        BroadsheetTemplate::ArcResolved => 8,
        BroadsheetTemplate::StormShelter => 9,
        BroadsheetTemplate::CommissionDone => 10,
        BroadsheetTemplate::FestivalEve => 11,
        BroadsheetTemplate::GogaiBulletin => 12,
    }
}

/// Deterministic nonzero event ID for a once-per-day regional event.
const fn daily_event_id(day: u64, template: BroadsheetTemplate, subject_id: u32) -> u64 {
    let raw = ((day & 0x00FF_FFFF) << 40) | (template_tag(template) << 32) | (subject_id as u64);
    if raw == 0 { 1 } else { raw }
}

/// Deterministic nonzero event ID for a tick-stamped action event.
const fn action_event_id(
    tick: u64,
    template: BroadsheetTemplate,
    subject_id: u32,
    secondary_id: u32,
) -> u64 {
    let mut z = tick.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ template_tag(template).wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ ((subject_id as u64) << 32)
        ^ (secondary_id as u64);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    let out = z ^ (z >> 31);
    if out == 0 { 1 } else { out }
}

/// Record a bounded [`EditorialEvent`] into `civics.events_today` when
/// `living_rev >= 1`. Ready for external sim hooks (e.g. masterwork crafting).
pub(crate) fn record_event(civics: &mut Civics, living_rev: u8, event: EditorialEvent) -> bool {
    if living_rev == 0 || event.event_id == 0 {
        return false;
    }
    EditorialDesk::record_bounded(&mut civics.events_today, event)
}

/// Record deterministic per-second regional events (storm shelter, shortage
/// start, clear dusk gathering) shared identically by active stepping and
/// dormant fast-forward. Depends strictly on `WorldClock` and settlement
/// population so active and dormant archives can never diverge due to dormant
/// walking shortcuts. Returns `true` if `civics.events_today` changed.
pub(super) fn record_second_events(
    civics: &mut Civics,
    living_rev: u8,
    clock: &WorldClock,
    tick: u64,
    prev_weather: crate::Weather,
    population: usize,
) -> bool {
    if living_rev == 0 {
        return false;
    }
    let mut changed = false;
    if clock.weather == crate::Weather::Storm {
        changed |= record_event(
            civics,
            living_rev,
            EditorialEvent {
                event_id: daily_event_id(clock.day, BroadsheetTemplate::StormShelter, 0),
                day: clock.day,
                tick,
                template: BroadsheetTemplate::StormShelter,
                subject_id: 0,
                secondary_id: population as u32,
                value: clock.second_of_day,
                magnitude: 50,
                urgent: false,
            },
        );
    }
    if population > 0
        && prev_weather == crate::Weather::Storm
        && clock.weather != crate::Weather::Storm
    {
        let wanted =
            (population as u64 * u64::from(crate::SHORTAGE_PER_RESIDENT)).min(1_000) as u16;
        changed |= record_event(
            civics,
            living_rev,
            EditorialEvent {
                event_id: daily_event_id(clock.day, BroadsheetTemplate::ShortageStarted, 0),
                day: clock.day,
                tick,
                template: BroadsheetTemplate::ShortageStarted,
                subject_id: 0,
                secondary_id: population as u32,
                value: u32::from(wanted),
                magnitude: wanted.min(100),
                urgent: true,
            },
        );
    }
    if population >= 2
        && clock.time == crate::TimeOfDay::Dusk
        && clock.weather == crate::Weather::Clear
    {
        let shortage_id = daily_event_id(clock.day, BroadsheetTemplate::ShortageStarted, 0);
        let shortage_today = civics
            .events_today
            .iter()
            .any(|ev| ev.event_id == shortage_id);
        if !shortage_today {
            changed |= record_event(
                civics,
                living_rev,
                EditorialEvent {
                    event_id: daily_event_id(clock.day, BroadsheetTemplate::DuskGathering, 0),
                    day: clock.day,
                    tick,
                    template: BroadsheetTemplate::DuskGathering,
                    subject_id: 0,
                    secondary_id: population as u32,
                    value: population as u32,
                    magnitude: 40,
                    urgent: false,
                },
            );
        }
    }
    changed
}

/// Deterministic conflict-optional *Kishōtenketsu* arc for a region.
///
/// Four independent twist-unlocking clues across four distinct channels satisfy
/// the Three-Clue Rule with zero bottlenecks, and all five peaceful resolution
/// paths are enabled so the arc never forces combat.
fn default_region_arc(region: RegionId, started_day: u64, arc_id: u32) -> ActiveArc {
    let clues = vec![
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
        ClueSpec {
            id: ClueId(4),
            channel: ClueChannel::BroadsheetNotice,
            fact_id: FactId(104),
            prerequisite: None,
            unlocks_twist: true,
        },
    ];
    ActiveArc::start(
        arc_id.max(1),
        [region.x, region.z],
        started_day,
        clues,
        ResolutionPath::ALL_MASK,
        3,
        &[],
    )
    .expect("default region arc satisfies Three-Clue invariants")
}

fn within_noticeboard_reach(sim: &Simulation, actor: &Body) -> bool {
    within(actor.position, xz(sim.plaza), AT_PLAZA_MM)
        || within(actor.position, xz(sim.stall()), INTERACTION_REACH_MM)
}

fn within_civic_reach(sim: &Simulation, actor: &Body) -> bool {
    within_noticeboard_reach(sim, actor)
        || sim.state.residents.iter().any(|resident| {
            within(
                actor.position,
                xz(resident.position()),
                INTERACTION_REACH_MM,
            )
        })
}

pub(super) fn check_investigate_clue(
    sim: &Simulation,
    actor: usize,
    clue: ClueId,
) -> Result<(), &'static str> {
    if clue.0 == 0 {
        return Err("Invalid clue id");
    }
    if sim.living_rev() == 0 {
        return Err(NOT_YET_IMPLEMENTED);
    }
    let body = sim.state.actors.get(actor).ok_or("Unknown actor")?;
    if !within_civic_reach(sim, body) {
        return Err("Outside interaction range");
    }
    let day = sim.clock().day;
    let fallback;
    let arc = match sim.state.living.civics.arc.active() {
        Some(active) => active,
        None => {
            fallback = default_region_arc(sim.region, day, 1);
            &fallback
        }
    };
    if arc.outcome.is_complete() {
        return Err(ArcError::ArcAlreadyCompleted.as_str());
    }
    if !matches!(arc.phase, ArcPhase::Ki | ArcPhase::Sho) {
        return Err("Arc already ready for resolution");
    }
    if day < arc.last_progress_day {
        return Err("Day timestamp cannot move backwards");
    }
    let idx = arc
        .clues
        .iter()
        .position(|c| c.id == clue)
        .ok_or(ArcError::UnknownClue(clue).as_str())?;
    if (arc.discovered_mask & (1u16 << idx)) != 0 {
        return Err("Clue already discovered");
    }
    if let Some(pid) = arc.clues[idx].prerequisite {
        let p_idx = arc
            .clues
            .iter()
            .position(|c| c.id == pid)
            .ok_or("Clue references an unknown prerequisite ClueId")?;
        if (arc.discovered_mask & (1u16 << p_idx)) == 0 {
            return Err("Clue prerequisite has not been discovered yet");
        }
    }
    Ok(())
}

pub(super) fn check_resolve_arc(
    sim: &Simulation,
    actor: usize,
    path: ResolutionPath,
) -> Result<(), &'static str> {
    if sim.living_rev() == 0 {
        return Err(NOT_YET_IMPLEMENTED);
    }
    let body = sim.state.actors.get(actor).ok_or("Unknown actor")?;
    if !within_civic_reach(sim, body) {
        return Err("Outside interaction range");
    }
    let Some(arc) = sim.state.living.civics.arc.active() else {
        return Err("No active story arc");
    };
    if arc.outcome.is_complete() {
        return Err(ArcError::ArcAlreadyCompleted.as_str());
    }
    if arc.phase != ArcPhase::Ten {
        return Err("Not enough twist clues discovered to enter Ten");
    }
    if sim.clock().day < arc.last_progress_day {
        return Err("Day timestamp cannot move backwards");
    }
    if arc.discovered_twist_clue_count() < usize::from(arc.min_clues_for_twist) {
        return Err("Not enough twist clues discovered to enter Ten");
    }
    if (arc.peaceful_paths_mask & path.bit()) == 0 {
        return Err(ArcError::DisallowedResolutionPath(path).as_str());
    }
    Ok(())
}

pub(super) fn check_post_notice(
    sim: &Simulation,
    actor: usize,
    kind: NoticeKind,
    wanted: ItemKind,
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
    if sim.living_rev() == 0 {
        return Err(NOT_YET_IMPLEMENTED);
    }
    // No claim or inventory-refund path exists for escrowed goods yet.
    if kind == NoticeKind::Offering {
        return Err(OFFERING_UNAVAILABLE);
    }
    let body = sim.state.actors.get(actor).ok_or("Unknown actor")?;
    if !within_noticeboard_reach(sim, body) {
        return Err("Outside interaction range");
    }
    let day = sim.clock().day;
    let civics = &sim.state.living.civics;
    // A full board needs at least one slot that pruning can actually release.
    let can_prune = |card: &NoticeCard| {
        card.is_expired(day)
            && civics.notice_escrows.get(&card.id).is_none_or(|escrow| {
                let poster = MarketParticipant::Actor(escrow.poster);
                sim.order_book()
                    .balance_after_deposit(poster, escrow.coins)
                    .is_ok()
            })
    };
    if civics.notices.len() >= MAX_NOTICES_PER_REGION
        && !civics.notices.cards().iter().any(can_prune)
    {
        return Err(NoticeError::BoardFull.as_str());
    }
    match kind {
        NoticeKind::Commission | NoticeKind::ShortageHelp | NoticeKind::MeibutsuWanted => {
            let bounty = notice_bounty_coins(kind, wanted, quantity, min_quality);
            let available = sim
                .state
                .order_book
                .account(MarketParticipant::Actor(actor))
                .map_or(0, |acct| acct.coins);
            if available < bounty {
                return Err("Insufficient coins for notice bounty");
            }
        }
        NoticeKind::Offering | NoticeKind::TeaGathering | NoticeKind::ArcClueLead => {}
    }
    Ok(())
}

pub(super) fn apply_investigate_clue(
    civics: &mut Civics,
    region: RegionId,
    day: u64,
    _actor: usize,
    clue: ClueId,
) -> bool {
    if civics.arc.is_idle() {
        let _ = civics.arc.set_active(default_region_arc(region, day, 1));
    }
    let Some(arc) = civics.arc.active_mut() else {
        return false;
    };
    if arc.outcome.is_complete() || !matches!(arc.phase, ArcPhase::Ki | ArcPhase::Sho) {
        return false;
    }
    let newly_discovered = matches!(arc.discover_clue(clue, day), Ok(true));
    if !newly_discovered {
        return false;
    }
    if arc.phase == ArcPhase::Ki {
        let _ = arc.advance_to_sho(day);
    }
    if arc.phase == ArcPhase::Sho
        && arc.discovered_twist_clue_count() >= usize::from(arc.min_clues_for_twist)
    {
        let _ = arc.advance_to_ten(day);
    }
    true
}

pub(super) fn apply_resolve_arc(
    civics: &mut Civics,
    living_rev: u8,
    day: u64,
    tick: u64,
    _actor: usize,
    path: ResolutionPath,
) -> bool {
    let Some(arc) = civics.arc.active_mut() else {
        return false;
    };
    if arc.resolve(path, day).is_err() {
        return false;
    }
    let arc_id = arc.arc_id;
    let discovered = arc.discovered_clue_count() as u32;
    record_event(
        civics,
        living_rev,
        EditorialEvent {
            event_id: action_event_id(
                tick,
                BroadsheetTemplate::ArcResolved,
                arc_id,
                path.bit() as u32,
            ),
            day,
            tick,
            template: BroadsheetTemplate::ArcResolved,
            subject_id: arc_id,
            secondary_id: u32::from(path.bit()),
            value: discovered,
            magnitude: 80,
            urgent: false,
        },
    );
    true
}

/// Apply a checked `PostNotice`, atomically reserving the poster's coins so
/// notice rewards can never be duplicated.
///
/// Returns `(civics_changed, order_book_changed)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_post_notice(
    civics: &mut Civics,
    order_book: &mut OrderBook,
    region: RegionId,
    day: u64,
    actor: usize,
    kind: NoticeKind,
    wanted: ItemKind,
    quantity: u8,
    min_quality: u8,
) -> (bool, bool) {
    // Re-prune expired notices and refund their escrows before checking room.
    let had_notices = civics.notices.len();
    let book_changed = prune_and_refund_expired(civics, order_book, day);
    // A pruned zero-escrow notice changes civics without touching the book.
    let pruned = book_changed || civics.notices.len() != had_notices;
    if kind == NoticeKind::Offering {
        return (pruned, book_changed);
    }
    if civics.notices.len() >= MAX_NOTICES_PER_REGION {
        return (pruned, book_changed);
    }
    let max_existing = civics
        .notices
        .cards()
        .iter()
        .map(|card| card.id)
        .max()
        .unwrap_or(0);
    let Some(notice_id) = civics.next_notice_id.max(max_existing).checked_add(1) else {
        return (pruned, book_changed);
    };
    let price_coins = notice_bounty_coins(kind, wanted, quantity, min_quality);
    let origin_biome = if matches!(kind, NoticeKind::MeibutsuWanted) {
        Some(target_meibutsu_biome(wanted, region_origin_biome(region)))
    } else {
        None
    };
    let card = NoticeCard {
        id: notice_id,
        kind,
        author: NoticeAuthor::Player(actor as u32),
        item: wanted,
        quantity: u16::from(quantity),
        min_quality,
        price_coins,
        region_id: region,
        origin_biome,
        posted_day: day,
        expiry_day: day.saturating_add(DEFAULT_NOTICE_DURATION_DAYS),
    };
    if card.validate().is_err() {
        return (pruned, book_changed);
    }
    // Reserve coins BEFORE posting; abort if simultaneous actions on the same
    // tick already spent the actor's balance.
    let poster = MarketParticipant::Actor(actor);
    if price_coins > 0 && order_book.withdraw_coins(poster, price_coins).is_err() {
        return (pruned, book_changed);
    }
    let reserved = price_coins > 0;
    if civics.notices.post_preserving_expired(card, day).is_err() {
        // Defensive rollback if post fails for any reason.
        if reserved {
            let _ = order_book.deposit_coins(poster, price_coins);
        }
        return (pruned, book_changed || reserved);
    }
    civics.next_notice_id = notice_id;
    if reserved {
        civics.notice_escrows.insert(
            notice_id,
            NoticeEscrow {
                poster: actor,
                coins: price_coins,
                delivered: 0,
            },
        );
    }
    (true, book_changed || reserved)
}

/// Remove expired notices and refund any unpaid escrowed coins back to
/// their original posters. Returns `true` if `order_book` changed.
fn prune_and_refund_expired(civics: &mut Civics, order_book: &mut OrderBook, day: u64) -> bool {
    let mut expired_ids = [0u64; MAX_NOTICES_PER_REGION];
    let mut expired_len = 0usize;
    for card in civics.notices.cards() {
        if card.is_expired(day) && expired_len < MAX_NOTICES_PER_REGION {
            expired_ids[expired_len] = card.id;
            expired_len += 1;
        }
    }
    let mut book_changed = false;
    for &id in &expired_ids[..expired_len] {
        if let Some(escrow) = civics.notice_escrows.get(&id) {
            let poster = MarketParticipant::Actor(escrow.poster);
            if escrow.coins > 0 {
                // Another payout may have filled the account during deferral.
                // Keep both records for the next prune if the credit won't fit.
                if order_book.deposit_coins(poster, escrow.coins).is_err() {
                    continue;
                }
                book_changed = true;
            }
            civics.notice_escrows.remove(&id);
        }
        civics.notices.remove(id);
    }
    book_changed
}

/// Rev>=1 civic hooks executed when `actor` delivers `item` as a `Gift` to
/// `resident_slot`:
/// 1. Pays one unit's share of at most one active coin-escrowed noticeboard card
///    posted by somebody else.
/// 2. Evaluates *meibutsu* origin stamp and distance-weighted *omiyage*
///    reciprocity bonus (bounded repeat decay, respecting personal space).
/// 3. Records `CommissionDone`, `ShortageCleared`, and `MeibutsuArrived`
///    broadsheet events into `civics.events_today`.
///
/// Returns `(civics_changed, order_book_changed)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn on_gift_delivered(
    civics: &mut Civics,
    living_rev: u8,
    order_book: &mut OrderBook,
    resident: &mut Resident,
    resident_slot: usize,
    actor: usize,
    item: Item,
    region: RegionId,
    day: u64,
    tick: u64,
    filled_resident_commission: bool,
    cleared_shortage: bool,
) -> (bool, bool) {
    if living_rev == 0 {
        return (false, false);
    }
    let mut civics_changed = false;
    let mut book_changed = false;

    if filled_resident_commission {
        civics_changed |= record_event(
            civics,
            living_rev,
            EditorialEvent {
                event_id: action_event_id(
                    tick,
                    BroadsheetTemplate::CommissionDone,
                    actor as u32,
                    resident_slot as u32,
                ),
                day,
                tick,
                template: BroadsheetTemplate::CommissionDone,
                subject_id: actor as u32,
                secondary_id: resident_slot as u32,
                value: u32::from(item_quality(item)),
                magnitude: u16::from(item_quality(item)),
                urgent: false,
            },
        );
    }

    if cleared_shortage {
        civics_changed |= record_event(
            civics,
            living_rev,
            EditorialEvent {
                event_id: action_event_id(
                    tick,
                    BroadsheetTemplate::ShortageCleared,
                    actor as u32,
                    resident_slot as u32,
                ),
                day,
                tick,
                template: BroadsheetTemplate::ShortageCleared,
                subject_id: actor as u32,
                secondary_id: resident_slot as u32,
                value: 1,
                magnitude: 80,
                urgent: false,
            },
        );
    }

    // 1. Noticeboard fulfillment: match the oldest active request card in
    //    deterministic (posted_day, id) order and pay this unit's share. A
    //    poster cannot fill their own card to reclaim its bounty.
    let item_origin_biome = match item.provenance.map(|p| p.maker_id) {
        Some(Maker::Resident(lot)) => Some(region_origin_biome(lot.region)),
        _ => None,
    };
    let matching_card = civics.notices.cards().iter().find_map(|card| {
        if card.is_expired(day) {
            return None;
        }
        if !matches!(
            card.kind,
            NoticeKind::Commission | NoticeKind::ShortageHelp | NoticeKind::MeibutsuWanted
        ) {
            return None;
        }
        if card.item != item.kind || item_quality(item) < card.min_quality {
            return None;
        }
        if card.origin_biome.is_some() && item_origin_biome != card.origin_biome {
            return None;
        }
        let escrow = civics.notice_escrows.get(&card.id)?;
        (escrow.poster != actor && escrow.delivered < card.quantity).then_some(*card)
    });

    if let Some(card) = matching_card
        && let Some(escrow) = civics.notice_escrows.get_mut(&card.id)
    {
        let delivered = escrow.delivered + 1;
        let unpaid = unpaid_bounty(card.price_coins, card.quantity, delivered);
        let share = escrow.coins.saturating_sub(unpaid);
        // A unit only counts once its share is paid, so no coins can vanish.
        if order_book
            .deposit_coins(MarketParticipant::Actor(actor), share)
            .is_ok()
        {
            escrow.delivered = delivered;
            escrow.coins = unpaid;
            civics_changed = true;
            book_changed = true;
            if delivered >= card.quantity {
                civics.notices.remove(card.id);
                civics.notice_escrows.remove(&card.id);
                record_event(
                    civics,
                    living_rev,
                    EditorialEvent {
                        event_id: action_event_id(
                            tick,
                            BroadsheetTemplate::CommissionDone,
                            actor as u32,
                            card.id as u32,
                        ),
                        day,
                        tick,
                        template: BroadsheetTemplate::CommissionDone,
                        subject_id: actor as u32,
                        secondary_id: card.id as u32,
                        value: card.price_coins.min(u64::from(u32::MAX)) as u32,
                        magnitude: 75,
                        urgent: false,
                    },
                );
            }
        }
    }

    // 2. Meibutsu stamp & distance-weighted Omiyage reciprocity (rev >= 1 only).
    if let Some(made) = item.provenance
        && let Maker::Resident(lot) = made.maker_id
        && let Ok(slot_key) = u16::try_from(resident_slot)
    {
        let origin_region = lot.region;
        let origin_biome = region_origin_biome(origin_region);
        let recipient_biome = region_origin_biome(region);
        let stamp = MeibutsuStamp::new(origin_biome, origin_region, made.tick_crafted / DAY_TICKS);
        if (!stamp.is_same_region(region) || !stamp.is_same_biome(recipient_biome))
            && (civics.omiyage.len() < MAX_OMIYAGE_RESIDENTS
                || civics.omiyage.contains_key(&slot_key))
        {
            let tracker = civics.omiyage.entry(slot_key).or_default();
            let bonus_bp = tracker.record_gift(&stamp, item.kind, region, recipient_biome);
            civics_changed = true;
            if bonus_bp > 0 {
                if let Some(person) = resident.routine.people.get_mut(&actor)
                    && person.boundaries.space_until <= day
                {
                    let base_trust = 1u32 + u32::from(made.quality / QUALITY_PER_TRUST);
                    let scaled = base_trust.saturating_mul(10);
                    let boosted = apply_omiyage_bonus(scaled, bonus_bp);
                    let extra_trust = boosted.saturating_sub(scaled).div_ceil(10);
                    if extra_trust > 0 {
                        person.add_trust(extra_trust, day);
                        person.boundaries.confides = person.effective_trust(day)
                            >= crate::CONFIDE_TRUST
                            && person.boundaries.space_until <= day;
                    }
                }
                record_event(
                    civics,
                    living_rev,
                    EditorialEvent {
                        event_id: action_event_id(
                            tick,
                            BroadsheetTemplate::MeibutsuArrived,
                            resident_slot as u32,
                            actor as u32,
                        ),
                        day,
                        tick,
                        template: BroadsheetTemplate::MeibutsuArrived,
                        subject_id: resident_slot as u32,
                        secondary_id: actor as u32,
                        value: u32::from(bonus_bp),
                        magnitude: (bonus_bp / 80).min(100),
                        urgent: false,
                    },
                );
            }
        }
    }

    (civics_changed, book_changed)
}

/// Midnight hook called via `living::midnight` (delegates to
/// [`midnight_region`] in `step.rs` which supplies `RegionId` and `OrderBook`).
pub(super) fn midnight(_civics: &mut Civics, _day: u64) -> bool {
    false
}

/// Full region-aware midnight civics step called on every [`DAY_TICKS`] boundary
/// in BOTH active stepping and dormant fast-forward, BEFORE
/// [`record_second_events`] records anything for the new day. A storm spanning
/// midnight is then two events, one per day, each published once:
/// 1. Rev-0 gate: immediate no-op (zero bytes persisted, zero arcs/broadsheets).
/// 2. Refund expired notices when possible and remove only settled cards.
/// 3. Rebuild `EditorialDesk` from persisted `events_today`, publish daily issue
///    into `broadsheets` via `publish_daily_into_archive`, and clear `events_today`.
/// 4. Advance active story arc gently via `ActiveArc::fast_forward_days` once
///    `day - last_progress_day >= GENTLE_SETTLE_DAYS`, or spawn the region's
///    deterministic story arc if idle.
///
/// Returns `(civics_changed, order_book_changed)`.
pub(super) fn midnight_region(
    living: &mut LivingRegion,
    order_book: Option<&mut OrderBook>,
    region: RegionId,
    day: u64,
) -> (bool, bool) {
    if living.rev == 0 {
        return (false, false);
    }
    let civics = &mut living.civics;
    let mut civics_changed = false;

    // A frozen book keeps each card and its escrow together for the next
    // unfrozen prune (midnight or post), including across a checkpoint.
    let had_notices = civics.notices.len();
    let book_changed = order_book.is_some_and(|book| prune_and_refund_expired(civics, book, day));
    if civics.notices.len() != had_notices || book_changed {
        civics_changed = true;
    }

    // 2. Rebuild EditorialDesk from events_today and publish daily broadsheet.
    if !civics.events_today.is_empty() {
        let mut desk = EditorialDesk::for_archive(&civics.broadsheets);
        for ev in civics.events_today.drain(..) {
            desk.record_event(ev);
        }
        let _ = desk.publish_daily_into_archive([region.x, region.z], day, &mut civics.broadsheets);
        civics_changed = true;
    }

    // 3. Gentle arc settling (via ActiveArc::fast_forward_days) or arc spawn.
    if let Some(arc) = civics.arc.active_mut() {
        if !arc.outcome.is_complete() {
            let elapsed = day.saturating_sub(arc.last_progress_day);
            if elapsed >= GENTLE_SETTLE_DAYS {
                arc.fast_forward_days(elapsed);
                let arc_id = arc.arc_id;
                let discovered = arc.discovered_clue_count() as u32;
                record_event(
                    civics,
                    living.rev,
                    EditorialEvent {
                        event_id: daily_event_id(day, BroadsheetTemplate::ArcResolved, arc_id),
                        day,
                        tick: day.saturating_mul(DAY_TICKS),
                        template: BroadsheetTemplate::ArcResolved,
                        subject_id: arc_id,
                        secondary_id: 0,
                        value: discovered,
                        magnitude: 60,
                        urgent: false,
                    },
                );
                civics_changed = true;
            }
        }
    } else if civics
        .arc
        .set_active(default_region_arc(region, day, 1))
        .is_ok()
    {
        civics_changed = true;
    }

    (civics_changed, book_changed)
}

pub(super) fn view_into(civics: &Civics, day: u64, out: &mut CivicsView) {
    out.notices.clear();
    out.notices.extend(
        civics
            .notices
            .cards()
            .iter()
            .filter(|card| !card.is_expired(day))
            .copied(),
    );
    out.latest_broadsheet = civics.broadsheets.latest().copied();
    let arc = civics.arc.active();
    out.arc_phase = arc.map(|a| a.phase);
    out.arc_outcome = arc.map(|a| a.outcome);
    out.arc_discovered_clues = arc.map_or(0, |a| a.discovered_mask);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Background, Building, BuildingKind, Memory, Motivation, Npc, Personality, Region,
        Settlement,
    };

    #[test]
    fn a_civics_view_with_more_notices_than_a_region_holds_is_refused() {
        let card = NoticeCard {
            id: 1,
            kind: NoticeKind::TeaGathering,
            author: NoticeAuthor::Player(0),
            item: ItemKind::TeaLeaf,
            quantity: 0,
            min_quality: 0,
            price_coins: 0,
            region_id: RegionId {
                seed: 1,
                x: 0,
                z: 0,
            },
            origin_biome: None,
            posted_day: 0,
            expiry_day: 1,
        };
        views::assert_list_cap(MAX_NOTICES_PER_REGION, |count| CivicsView {
            notices: vec![card; count],
            ..Default::default()
        });
    }

    fn tiny_hamlet(seed: u64) -> WorldBundle {
        let id = RegionId { seed, x: 0, z: 0 };
        let lot = |slot| LotId { region: id, slot };
        let buildings = [(4_000, "Ren"), (8_000, "Mio")]
            .into_iter()
            .enumerate()
            .map(|(slot, (x, name))| {
                let home = lot(slot as u8);
                Building {
                    id: home,
                    base: PositionMm([x, 0, 5_000]),
                    kind: BuildingKind::Cottage,
                    size_mm: [1_000; 3],
                    layers: Vec::new(),
                    resident: Profile {
                        npc: Npc {
                            id: NpcId::Resident(home),
                            personality: Personality::Patient,
                            background: Background::HillFarmer,
                            motivation: Motivation::FeedNeighbours,
                            memories: vec![Memory::Settled(home)],
                        },
                        name: name.to_string(),
                        secondary_trait: Personality::Cautious,
                        history: format!("{name} settled here."),
                        daily_drive: "Tends the plot.".to_string(),
                        home,
                        workplace: home,
                    },
                }
            })
            .collect();
        WorldBundle::new(Region {
            schema: 2,
            generator: 2,
            id,
            side: 5,
            spacing_mm: 4_000,
            water_mm: vec![None; 25],
            heights_mm: vec![0; 25],
            biome_weights: vec![[255, 0, 0, 0]; 25],
            scatter: Vec::new(),
            settlement: Settlement {
                centre: PositionMm([6_000, 0, 8_000]),
                plaza: None,
                roads: Vec::new(),
                buildings,
            },
        })
        .unwrap()
    }

    #[test]
    fn active_and_fast_forward_publish_identical_archives_and_gentle_arc_settle() {
        // Find a seed that has a storm within the first 3 days so weather
        // broadsheets fire organically in both active and dormant runs.
        let seed = (0..64u64)
            .find(|&s| {
                (0..3 * crate::DAY_SECONDS)
                    .any(|sec| WorldClock::at_second(s, sec).weather == crate::Weather::Storm)
            })
            .expect("seed with storm in first 3 days");
        let bundle = tiny_hamlet(seed);
        let mut active = Simulation::new(&bundle, 1).unwrap();
        active.enable_living();
        let saved = active.save().unwrap();
        let mut dormant = Simulation::restore(&bundle, &saved).unwrap();

        let target = 3 * DAY_TICKS;
        for _ in 0..target {
            active.step(&[]).unwrap();
        }
        dormant.fast_forward(target);

        assert!(!active.living().civics.broadsheets.is_empty());
        assert_eq!(
            active.living().civics.broadsheets,
            dormant.living().civics.broadsheets
        );
        assert_eq!(active.living().civics.arc, dormant.living().civics.arc);
        assert_eq!(
            active.living().civics.events_today,
            dormant.living().civics.events_today
        );

        // Advance past GENTLE_SETTLE_DAYS (14) to verify gentle arc conclusion parity.
        let settle_target = (GENTLE_SETTLE_DAYS + 2) * DAY_TICKS;
        for _ in target..settle_target {
            active.step(&[]).unwrap();
        }
        dormant.fast_forward(settle_target);

        let active_arc = active.living().civics.arc.active().unwrap();
        let dormant_arc = dormant.living().civics.arc.active().unwrap();
        assert_eq!(active_arc.phase, ArcPhase::Ketsu);
        assert_eq!(active_arc.outcome, ArcOutcome::GentlyConcluded);
        assert_eq!(active_arc, dormant_arc);
        assert_eq!(
            active.living().civics.broadsheets,
            dormant.living().civics.broadsheets
        );
    }

    fn region_with_biome(biome: OriginBiome) -> RegionId {
        (-32..32)
            .flat_map(|x| (-32..32).map(move |z| RegionId { seed: 3, x, z }))
            .find(|&region| region_origin_biome(region) == biome)
            .expect("biome within 32 regions of the origin")
    }

    #[test]
    fn unpaid_bounty_shares_sum_to_the_exact_price() {
        for quantity in 1..=MAX_NOTICE_QUANTITY {
            for price in [0, 1, 7, 20, 100, 4_999, MAX_NOTICE_PRICE_COINS] {
                assert_eq!(unpaid_bounty(price, quantity, 0), price);
                assert_eq!(unpaid_bounty(price, quantity, quantity), 0);
                let share = price / u64::from(quantity);
                for unit in 0..quantity {
                    let paid = unpaid_bounty(price, quantity, unit)
                        - unpaid_bounty(price, quantity, unit + 1);
                    assert!(paid == share || paid == share + 1, "{price}/{quantity}");
                }
            }
        }
    }

    #[test]
    fn meibutsu_notice_accepts_only_items_from_the_wanted_biome() {
        let bundle = tiny_hamlet(3);
        let mut sim = Simulation::new(&bundle, 2).unwrap();
        let home = sim.region;
        let mut civics = Civics::default();
        let mut book = OrderBook::default();
        book.deposit_coins(MarketParticipant::Actor(0), 500)
            .unwrap();
        assert_eq!(
            apply_post_notice(
                &mut civics,
                &mut book,
                home,
                1,
                0,
                NoticeKind::MeibutsuWanted,
                ItemKind::Pot,
                1,
                0,
            ),
            (true, true)
        );
        let card = civics.notices.cards()[0];
        assert_eq!(card.origin_biome, Some(OriginBiome::RiversideStone));

        let from = |biome| {
            let lot = LotId {
                region: region_with_biome(biome),
                slot: 0,
            };
            Item::crafted(ItemKind::Pot, Maker::Resident(lot), 60, 3, 2)
        };
        let mut deliver = |civics: &mut Civics, book: &mut OrderBook, item, tick| {
            on_gift_delivered(
                civics,
                1,
                book,
                &mut sim.state.residents[0],
                0,
                1,
                item,
                home,
                1,
                tick,
                false,
                false,
            )
        };
        let coins = |book: &OrderBook| {
            book.account(MarketParticipant::Actor(1))
                .map_or(0, |account| account.coins)
        };

        // The right kind made locally, made elsewhere, or with no maker at all.
        let rejected = [
            Item::crafted(ItemKind::Pot, Maker::Actor(1), 60, 3, 2),
            from(OriginBiome::HighlandPine),
            Item {
                provenance: None,
                ..from(OriginBiome::RiversideStone)
            },
        ];
        for (tick, item) in (DAY_TICKS..).zip(rejected) {
            deliver(&mut civics, &mut book, item, tick);
            assert_eq!(civics.notices.cards(), [card], "{item:?}");
            assert_eq!(civics.notice_escrows[&card.id].delivered, 0);
            assert_eq!(coins(&book), 0);
        }

        let genuine = from(OriginBiome::RiversideStone);
        deliver(&mut civics, &mut book, genuine, DAY_TICKS + 10);
        assert!(civics.notices.is_empty() && civics.notice_escrows.is_empty());
        assert_eq!(coins(&book), card.price_coins);
    }

    #[test]
    fn overflowing_deferred_refund_survives_a_post_and_restart_until_credit_fits() {
        let bundle = tiny_hamlet(3);
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        sim.enable_living();
        let poster = MarketParticipant::Actor(0);
        let balance = |sim: &Simulation| sim.order_book().account(poster).unwrap().coins;
        let post = RegionIntent::PostNotice {
            kind: NoticeKind::Commission,
            wanted: ItemKind::Reed,
            quantity: 1,
            min_quality: 0,
        };
        sim.deposit_market_coins(poster, u64::MAX).unwrap();
        sim.step(&[post]).unwrap();
        let expired = sim.living().civics.notices.cards()[0];
        assert!(expired.price_coins > 0);
        sim.fast_forward_with_refund_policy(expired.expiry_day * DAY_TICKS, true);
        let mut sim = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();

        // Model a bounty credit taking the last space before the next prune.
        sim.deposit_market_coins(poster, expired.price_coins)
            .unwrap();
        assert_eq!(balance(&sim), u64::MAX);
        let free = RegionIntent::PostNotice {
            kind: NoticeKind::TeaGathering,
            wanted: ItemKind::Reed,
            quantity: 0,
            min_quality: 0,
        };
        // A pending refund occupies a slot even though the card is hidden.
        let mut full = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
        for _ in 1..MAX_NOTICES_PER_REGION {
            full.step(&[free]).unwrap();
        }
        assert_eq!(full.check(0, free), Err(NoticeError::BoardFull.as_str()));

        // Posting retries the refund before it reserves the new bounty.
        sim.step(&[post]).unwrap();
        let mut sim = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
        let civics = &sim.living().civics;
        assert_eq!(civics.notices.len(), 2);
        let active = civics.notices.cards()[1];
        assert_eq!(civics.notices.cards(), &[expired, active]);
        assert_eq!(
            civics.notice_escrows[&expired.id].coins,
            expired.price_coins
        );
        assert_eq!(balance(&sim), u64::MAX - active.price_coins);
        assert_eq!(sim.region_board().civics.notices, [active]);

        // The new reservation made room. Only the old obligation settles.
        for _ in 0..2 {
            sim.step(&[free]).unwrap();
            assert_eq!(balance(&sim), u64::MAX);
            let civics = &sim.living().civics;
            assert!(!civics.notices.cards().contains(&expired));
            assert_eq!(civics.notice_escrows.len(), 1);
            assert_eq!(civics.notice_escrows[&active.id].coins, active.price_coins);
        }
    }

    #[test]
    fn aborted_post_still_reports_a_pruned_zero_escrow_notice() {
        let region = RegionId {
            seed: 3,
            x: 0,
            z: 0,
        };
        let mut civics = Civics::default();
        let mut book = OrderBook::default();
        let mut post = |civics: &mut Civics, day, kind, quantity| {
            let wanted = ItemKind::Reed;
            apply_post_notice(civics, &mut book, region, day, 0, kind, wanted, quantity, 0)
        };
        assert_eq!(
            post(&mut civics, 0, NoticeKind::TeaGathering, 0),
            (true, false)
        );
        // Actor 0 has no coins, so the commission aborts after the prune.
        let day = DEFAULT_NOTICE_DURATION_DAYS;
        assert_eq!(
            post(&mut civics, day, NoticeKind::Commission, 1),
            (true, false)
        );
        assert!(civics.notices.is_empty());
        assert_eq!(
            post(&mut civics, day, NoticeKind::Commission, 1),
            (false, false)
        );
    }

    #[test]
    fn storm_across_midnight_never_repeats_an_event_in_consecutive_issues() {
        let storm =
            |seed, second| WorldClock::at_second(seed, second).weather == crate::Weather::Storm;
        let midnight = 2 * crate::DAY_SECONDS;
        let seed = (0..4_096u64)
            .find(|&seed| storm(seed, midnight - 1) && storm(seed, midnight))
            .expect("seed with a storm spanning the second midnight");
        let bundle = tiny_hamlet(seed);

        for dormant in [false, true] {
            let mut sim = Simulation::new(&bundle, 1).unwrap();
            sim.enable_living();
            let advance = |sim: &mut Simulation, to: u64| {
                if dormant {
                    sim.fast_forward(to);
                } else {
                    while sim.tick() < to {
                        sim.step(&[]).unwrap();
                    }
                }
            };
            let mut published = std::collections::BTreeSet::new();
            let mut storms = 0;
            for day in 1..=4u64 {
                advance(&mut sim, day * DAY_TICKS - 1);
                let buffered = sim.living().civics.events_today.clone();
                advance(&mut sim, day * DAY_TICKS);
                let civics = &sim.living().civics;
                assert!(civics.events_today.iter().all(|ev| ev.day == day));
                let Some(issue) = civics.broadsheets.latest().filter(|i| i.day == day) else {
                    continue;
                };
                for headline in issue.headlines.as_slice() {
                    // Anything first recorded at midnight itself belongs to the
                    // new day, so every headline was buffered before it.
                    let event = buffered
                        .iter()
                        .find(|ev| ev.to_headline(headline.salience) == *headline)
                        .unwrap_or_else(|| panic!("day {day}: {headline:?} is not yesterday's"));
                    assert!(
                        published.insert(event.event_id),
                        "day {day}: event {} repeated (dormant: {dormant})",
                        event.event_id
                    );
                    storms += usize::from(headline.template == BroadsheetTemplate::StormShelter);
                }
            }
            assert!(
                storms >= 2,
                "both stormy days reported (dormant: {dormant})"
            );
        }
    }
}
