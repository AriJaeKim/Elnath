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
    NoticeCard, NoticeKind,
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

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}

/// Reserved poster escrow backing one active player-posted noticeboard card.
///
/// Coins or items are withdrawn at posting time and released at most once
/// (to the fulfiller upon completion, or refunded to the poster upon expiry).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoticeEscrow {
    pub poster: usize,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub coins: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<Item>,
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
        if self.notice_escrows.len() > MAX_NOTICES_PER_REGION {
            return false;
        }
        for (&notice_id, escrow) in &self.notice_escrows {
            let Some(card) = self.notices.cards().iter().find(|c| c.id == notice_id) else {
                return false;
            };
            if escrow.poster >= MAX_ACTORS {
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
                NoticeKind::Offering => {
                    if escrow.coins != 0
                        || escrow.items.len() != usize::from(card.quantity)
                        || escrow.items.iter().any(|item| {
                            item.kind != card.item || item_quality(*item) < card.min_quality
                        })
                    {
                        return false;
                    }
                }
                NoticeKind::Commission | NoticeKind::ShortageHelp | NoticeKind::MeibutsuWanted => {
                    if escrow.coins != card.price_coins || !escrow.items.is_empty() {
                        return false;
                    }
                }
                NoticeKind::TeaGathering | NoticeKind::ArcClueLead => {
                    if escrow.coins != 0 || !escrow.items.is_empty() {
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
        ItemKind::Reed | ItemKind::Clay | ItemKind::Ore => 20,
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
    let body = sim.state.actors.get(actor).ok_or("Unknown actor")?;
    if !within_noticeboard_reach(sim, body) {
        return Err("Outside interaction range");
    }
    let day = sim.clock().day;
    let active_cards = sim
        .state
        .living
        .civics
        .notices
        .cards()
        .iter()
        .filter(|card| !card.is_expired(day))
        .count();
    if active_cards >= MAX_NOTICES_PER_REGION {
        return Err("Notice board has reached MAX_NOTICES_PER_REGION");
    }
    match kind {
        NoticeKind::Offering => {
            let crafter = sim.state.crafters.get(actor).ok_or("Unknown actor")?;
            let matching = crafter
                .inventory()
                .items()
                .iter()
                .filter(|item| item.kind == wanted && item_quality(**item) >= min_quality)
                .count();
            if matching < usize::from(quantity) {
                return Err("Missing items to reserve for offering notice");
            }
        }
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
        NoticeKind::TeaGathering | NoticeKind::ArcClueLead => {}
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

/// Apply a checked `PostNotice`, atomically reserving the poster's coins or
/// inventory goods so notice rewards can never be duplicated.
///
/// Returns `(civics_changed, order_book_changed)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_post_notice(
    civics: &mut Civics,
    crafter: &mut Crafter,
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
    let mut book_changed = prune_and_refund_expired(civics, order_book, day);
    if civics.notices.len() >= MAX_NOTICES_PER_REGION {
        return (book_changed, book_changed);
    }
    let max_existing = civics
        .notices
        .cards()
        .iter()
        .map(|card| card.id)
        .max()
        .unwrap_or(0);
    let Some(notice_id) = civics.next_notice_id.max(max_existing).checked_add(1) else {
        return (book_changed, book_changed);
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
        return (book_changed, book_changed);
    }
    // Reserve resources BEFORE posting; abort without mutating if simultaneous
    // actions on the same tick already spent the actor's balance or goods.
    let escrow = match kind {
        NoticeKind::Offering => {
            let need = usize::from(quantity);
            let mut matching_slots: Vec<usize> = crafter
                .inventory()
                .items()
                .iter()
                .enumerate()
                .filter_map(|(slot, item)| {
                    (item.kind == wanted && item_quality(*item) >= min_quality).then_some(slot)
                })
                .take(need)
                .collect();
            if matching_slots.len() < need {
                return (book_changed, book_changed);
            }
            matching_slots.sort_unstable_by(|a, b| b.cmp(a));
            let mut reserved = Vec::with_capacity(need);
            for slot in matching_slots {
                if let Some(item) = crafter.give(slot) {
                    reserved.push(item);
                }
            }
            reserved.reverse();
            NoticeEscrow {
                poster: actor,
                coins: 0,
                items: reserved,
                delivered: 0,
            }
        }
        NoticeKind::Commission | NoticeKind::ShortageHelp | NoticeKind::MeibutsuWanted => {
            if order_book
                .withdraw_coins(MarketParticipant::Actor(actor), price_coins)
                .is_err()
            {
                return (book_changed, book_changed);
            }
            book_changed = true;
            NoticeEscrow {
                poster: actor,
                coins: price_coins,
                items: Vec::new(),
                delivered: 0,
            }
        }
        NoticeKind::TeaGathering | NoticeKind::ArcClueLead => NoticeEscrow {
            poster: actor,
            coins: 0,
            items: Vec::new(),
            delivered: 0,
        },
    };
    if civics.notices.post(card, day).is_err() {
        // Defensive rollback if post fails for any reason.
        if escrow.coins > 0 {
            let _ = order_book.deposit_coins(MarketParticipant::Actor(actor), escrow.coins);
            book_changed = true;
        }
        for item in escrow.items {
            let _ = order_book.deposit_item(MarketParticipant::Actor(actor), item);
            book_changed = true;
        }
        return (book_changed, book_changed);
    }
    civics.next_notice_id = notice_id;
    if escrow.coins > 0 || !escrow.items.is_empty() {
        civics.notice_escrows.insert(notice_id, escrow);
    }
    (true, book_changed)
}

/// Remove expired notices and refund any unfulfilled escrowed coins or items
/// back to their original posters. Returns `true` if `order_book` changed.
fn prune_and_refund_expired(civics: &mut Civics, order_book: &mut OrderBook, day: u64) -> bool {
    let mut expired_ids = [0u64; MAX_NOTICES_PER_REGION];
    let mut expired_len = 0usize;
    for card in civics.notices.cards() {
        if card.is_expired(day) && expired_len < MAX_NOTICES_PER_REGION {
            expired_ids[expired_len] = card.id;
            expired_len += 1;
        }
    }
    if expired_len == 0 {
        return false;
    }
    civics.notices.prune_expired(day);
    let mut book_changed = false;
    for &id in &expired_ids[..expired_len] {
        if let Some(escrow) = civics.notice_escrows.remove(&id) {
            let poster = MarketParticipant::Actor(escrow.poster);
            if escrow.coins > 0 && order_book.deposit_coins(poster, escrow.coins).is_ok() {
                book_changed = true;
            }
            for item in escrow.items {
                if order_book.deposit_item(poster, item).is_ok() {
                    book_changed = true;
                }
            }
        }
    }
    book_changed
}

/// Rev>=1 civic hooks executed when `actor` delivers `item` as a `Gift` to
/// `resident_slot`:
/// 1. Matches and pays out at most one active coin-escrowed noticeboard card.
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
    //    deterministic (posted_day, id) order and pay its escrow at most once.
    let item_origin_biome = match item.provenance.map(|p| p.maker_id) {
        Some(Maker::Resident(lot)) => Some(region_origin_biome(lot.region)),
        _ => None,
    };
    let matching_notice_id = civics.notices.cards().iter().find_map(|card| {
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
        if let Some(wanted_biome) = card.origin_biome {
            let biome_matches =
                item_origin_biome == Some(wanted_biome) || wanted_biome.is_specialty(item.kind);
            if !biome_matches {
                return None;
            }
        }
        let escrow = civics.notice_escrows.get(&card.id)?;
        (escrow.delivered < card.quantity).then_some((card.id, card.quantity))
    });

    if let Some((notice_id, required_qty)) = matching_notice_id {
        civics_changed = true;
        let completed = if let Some(escrow) = civics.notice_escrows.get_mut(&notice_id) {
            escrow.delivered = escrow.delivered.saturating_add(1);
            escrow.delivered >= required_qty
        } else {
            false
        };
        if completed {
            civics.notices.remove(notice_id);
            if let Some(escrow) = civics.notice_escrows.remove(&notice_id) {
                if escrow.coins > 0
                    && order_book
                        .deposit_coins(MarketParticipant::Actor(actor), escrow.coins)
                        .is_ok()
                {
                    book_changed = true;
                }
                record_event(
                    civics,
                    living_rev,
                    EditorialEvent {
                        event_id: action_event_id(
                            tick,
                            BroadsheetTemplate::CommissionDone,
                            actor as u32,
                            notice_id as u32,
                        ),
                        day,
                        tick,
                        template: BroadsheetTemplate::CommissionDone,
                        subject_id: actor as u32,
                        secondary_id: notice_id as u32,
                        value: escrow.coins.min(u64::from(u32::MAX)) as u32,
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
/// in BOTH active stepping and dormant fast-forward:
/// 1. Rev-0 gate: immediate no-op (zero bytes persisted, zero arcs/broadsheets).
/// 2. Prune expired notices (`prune_expired(day)`) and refund unfulfilled escrows.
/// 3. Rebuild `EditorialDesk` from persisted `events_today`, publish daily issue
///    into `broadsheets` via `publish_daily_into_archive`, and clear `events_today`.
/// 4. Advance active story arc gently via `ActiveArc::fast_forward_days` once
///    `day - last_progress_day >= GENTLE_SETTLE_DAYS`, or spawn the region's
///    deterministic story arc if idle.
///
/// Returns `(civics_changed, order_book_changed)`.
pub(super) fn midnight_region(
    living: &mut LivingRegion,
    order_book: &mut OrderBook,
    region: RegionId,
    day: u64,
) -> (bool, bool) {
    if living.rev == 0 {
        return (false, false);
    }
    let civics = &mut living.civics;
    let mut civics_changed = false;

    // 1. Prune expired notices and refund any unfulfilled escrows.
    let had_notices = civics.notices.len();
    let book_changed = prune_and_refund_expired(civics, order_book, day);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Background, Building, BuildingKind, Memory, Motivation, Npc, Personality, Region,
        Settlement,
    };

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
}
