//! The flooded road, one command per turn on its recorded 30 Hz tick, and
//! the continuous region simulation on the authoritative 60 Hz tick.
pub mod action_fsm;
pub mod arc;
mod atlas;
pub mod chronicle;
pub mod combat;
pub mod ecology;
mod expedition;
pub mod fauna;
pub mod fishing;
#[cfg(test)]
#[path = "../tests/support/heap.rs"]
mod heap;
pub mod inhabitation;
pub use expedition::{BridgeState, ExpeditionPack};
pub mod camera_shake;
mod clock;
mod content_ir;
pub use content_ir::*;
mod craft;
mod decisions;
pub use decisions::*;
mod dialogue;
mod dodge;
mod events;
pub mod fighter;
mod glide;
mod hitbox;
mod input_ring;
pub mod inspect;
mod journal;
mod market;
mod npc_memory;
mod obstacle;
pub mod pve;
mod route;
mod routine;
mod session;
mod shore;
mod simulation;
mod social;
mod terrain;
mod trail;
mod xr_bridge;

/// Shared ceiling for a world or standalone snapshot, including the JSON envelope.
/// A growing atlas can contain many dormant regions. Never publish an unreadable save.
pub const MAX_SAVE_BYTES: usize = 64 * 1024 * 1024;
const OVERSIZED_SAVE: &str = "Save exceeds byte limit";

/// Check both file metadata and the actual bounded read to catch concurrent growth.
pub fn check_save_size(len_bytes: u64) -> std::io::Result<()> {
    if len_bytes > MAX_SAVE_BYTES as u64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            OVERSIZED_SAVE,
        ));
    }
    Ok(())
}

fn checked_save(bytes: Vec<u8>) -> serde_json::Result<Vec<u8>> {
    check_save_size(bytes.len() as u64).map_err(serde_json::Error::io)?;
    Ok(bytes)
}

// Preserve the existing public restore signatures and per-format diagnostics.
fn decode_save<'a, T: serde::Deserialize<'a>>(
    bytes: &'a [u8],
    malformed: &'static str,
) -> Result<T, &'static str> {
    check_save_size(bytes.len() as u64).map_err(|_| OVERSIZED_SAVE)?;
    serde_json::from_slice(bytes).map_err(|_| malformed)
}

pub use atlas::{
    ATLAS_SCHEMA, Atlas, BORDER_REACH_MM, Crossing, DORMANT_LOADED_MAX, DigestStats,
    PREFETCH_CACHE_MAX, PrefetchPlan, RegionCoord, RegionStatus,
};
pub use clock::{DAY_SECONDS, DAY_TICKS, TimeOfDay, WEATHER_PERIOD_SECONDS, Weather, WorldClock};
pub use craft::{
    BARTER_COST, BARTER_TICKS, BUY_COST, Boosts, Completed, Crafter, MAX_TECHNIQUE_BELT_SLOTS,
    Task, TechniqueBelt,
};
pub use dodge::{DODGE_DISTANCE_MM, DODGE_RECOVERY_TICKS, DODGE_TICKS, Dodge};
pub use events::{
    GATHERING_MORALE, LocalEvent, LocalEvents, SHORTAGE_GIFT_RELIEF, SHORTAGE_PER_RESIDENT,
    SHORTAGE_SECONDS, SHORTAGE_STORM_SECONDS,
};
pub use fighter::{BASE_POISE_THRESHOLD, Fighter, MAX_FIGHTER_HP};
pub use hitbox::{
    CAPSULE_HALF_SEGMENT_MM, CAPSULE_RADIUS_MM, DUMMY_HEALTH, Defence, FULL_CIRCLE_COS_PERMILLE,
    GUARD_CHIP_DIVISOR, GUARD_IMPACT_DIVISOR, HALF_CIRCLE_COS_PERMILLE, HEAVY_FLINCH_TICKS,
    HEAVY_HITSTOP_TICKS, Hit, HitReaction, Hurtbox, LIGHT_FLINCH_TICKS, LIGHT_HITSTOP_TICKS,
    MAX_SWING_REACH_MM, MAX_SWING_RISE_MM, NARROW_SWING_COS_PERMILLE, PracticeDummy,
    STRIKE_COS_PERMILLE, STRIKE_REACH_MM, STRIKE_RECOVERY_TICKS, Strike, StrikeOutcome,
    StrikeWeight, Swing, Target, WIDE_SWING_COS_PERMILLE,
};
pub use input_ring::InputRing;
pub use journal::Journal;
pub use market::{
    DEFAULT_MARKET_FEE_BPS, LimitOrder, ListingId, MARKET_CAPACITY, MARKET_FEE_BPS_SCALE,
    MAX_MARKET_FEE_BPS, MAX_OPEN_ORDERS, MAX_ORDER_QUANTITY, MarketAccount, MarketConfig,
    MarketLedgerTotals, MarketParticipant, ORDER_BOOK_SCHEMA, OrderBook, OrderCommand, OrderId,
    OrderOutcome, OrderReceipt, OrderSide, SHELF_LIFE_DAYS, SLOTS_PER_KIND, TradeFill,
    fee_for_price,
};
pub use npc_memory::{
    EpisodicMemory, GOSSIP_ATTENUATION_BPS, GOSSIP_HEARING_RADIUS_MM, GOSSIP_INTERVAL_TICKS,
    MAX_GOSSIP_HOPS, MAX_MEMORIES_PER_RESIDENT, MAX_NET_SENTIMENT, MAX_SENTIMENT_DELTA,
    MEMORY_DECAY_HALF_LIFE_TICKS, MemoryDedupeKey, MemoryEvent, MemoryEventKind, MemorySubject,
    NPC_MEMORY_SCHEMA, ResidentMemoryBank, ResidentMemoryIter, ResidentMemoryRing,
    SENTIMENT_BPS_SCALE, attenuate_sentiment, clamp_sentiment_delta, decayed_sentiment,
    within_hearing_radius,
};
pub use routine::{
    Bond, DAILY_SPOILAGE_BPS, Episode, Event, FRIEND_SECONDS, MAX_BONDS, MAX_EPISODES,
    MAX_RESIDENT_SUPPLIES, Relationship, Routine, SELLER_NET_RAW, STALL_TAX_RAW,
};
pub use session::SessionJournal;
pub use simulation::{
    ActionContact, ActionKind, ActionTracker, ActiveDuel, ActorAction, CHECKPOINT_SCHEMA, Civics,
    CivicsView, DuelOfferRecord, Duels, DuelsView, FighterView, IntentCadence, LIVING_REV,
    LivingRegion, MAX_ACTIVE_DUELS, MAX_DUEL_OFFERS, MAX_REGION_PLOTS, MAX_WILDS_CREATURES,
    MasteryView, NOT_YET_IMPLEMENTED, NoticeEscrow, OwnerMastery, PlotAction, PlotSiteView, Plots,
    PlotsView, ProgressionView, RegionBoard, RegionIntent, Resident, SANCTUARY_MARGIN_MM,
    SanctuaryRect, Simulation, TechniqueBeltView, TechniqueSlotSummary, Whereabouts, WildlifeView,
    Wilds, WildsView,
};
pub use social::{
    Boundaries, CONFIDE_TRUST, GOSSIP_DAYS, HeardFrom, MAX_HEARSAY, MAX_HOPS, MAX_REPUTATION,
    MAX_TRUST, NOTEWORTHY_QUALITY, noteworthy,
};
pub use terrain::{Body, MovementTerrain};
pub use xr_bridge::XrIntentBridge;

use bevy_app::FixedUpdate;
use bevy_ecs::prelude::{Mut, Res, ResMut, Resource, Schedule, World};
use bevy_rapier3d::{math::Vect, prelude::Collider};
pub use elnath_core::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Thirty seconds of expedition ticks.
const OFFER_TICKS: u64 = 900;
/// The flooded road shares the region clock under a fixed seed.
const VALLEY_SEED: u64 = 42;
const INTERACTION_RADIUS_M: f32 = 2.0;
/// Latest bank phase, in expedition ticks, at which the apprentice advises
/// starting a wade. Later starts can still finish with less room.
pub const FORD_ADVICE_PHASE: u32 = 150;
const CONTENT: &str = include_str!("../../../content/valley.json");

#[derive(Resource)]
struct Map(ValleyMap);

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct Player {
    pub place: Place,
    /// Millimetres relative to the current interaction anchor. Omit legacy origins.
    #[serde(skip_serializing_if = "PositionMm::is_origin")]
    pub offset: PositionMm,
    pub enrolled: bool,
    pub claimed: bool,
    pub ingredients: bool,
    pub seal: Option<Actor>,
    pub offer_until: Option<u64>,
    pub inspection: Inspection,
    // Only the current trip may supply the maker on a claim.
    stamp: Option<Actor>,
    // A release at the depot ends this trip. The other runner may still be waiting.
    #[serde(skip_serializing_if = "Option::is_none")]
    abandoned_claim: Option<u64>,
}

/// Flood state at one phase of the tide period.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TideBand {
    Low,
    Warning,
    Surge,
}

impl TideBand {
    fn at(map: &ValleyMap, phase: u32) -> Self {
        if phase >= map.surge_tick {
            Self::Surge
        } else if phase >= map.warning_tick {
            Self::Warning
        } else {
            Self::Low
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Warning => "warning",
            Self::Surge => "surge",
        }
    }
}

/// What a wade does when it starts on arrival at the bank.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WadeForecast {
    Finishes,
    SweptBack,
    Refused,
}

/// Prediction for leaving town by the ford now and wading on arrival. All
/// times are expedition ticks. A turn by either player before departure
/// makes it stale, so read it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FordForecast {
    pub bank_phase: u32,
    pub tide: TideBand,
    pub wade: WadeForecast,
    /// Shortest wait in town before a departure whose wade finishes.
    pub wait_ticks: u32,
    /// How much later the player could leave and still finish. Zero is the
    /// last departure that works, or a wade that would not finish.
    pub margin_ticks: u32,
    /// Town to depot without waiting or being swept back.
    pub route_ticks: u32,
}

impl FordForecast {
    pub fn within_advice(self) -> bool {
        self.wade == WadeForecast::Finishes && self.bank_phase <= FORD_ADVICE_PHASE
    }
}

/// Forecast a departure at `town_phase` on a validated map. The only caller
/// is [`Game::ford_preview`], which passes the current phase. It takes a plain
/// phase and no actor so that a later slice can reuse it for a phase decoded
/// from a public board.
fn ford_forecast(map: &ValleyMap, town_phase: u32) -> FordForecast {
    let ticks = |mm: u32| mm.div_ceil(EXPEDITION_MM_PER_TICK);
    let approach_mm = map.approach_mm();
    let approach = ticks(approach_mm);
    let water = ticks(map.water_mm);
    let exit = ticks(map.ford_mm - map.water_mm - approach_mm);
    let period = map.period_ticks;
    // Reduce both terms first so a large phase cannot overflow the sum.
    let bank_phase = (town_phase % period + approach % period) % period;
    // Validation keeps the crossing within the dry part of one period, so
    // phase 0 always works.
    let last_start = map.surge_tick - water;
    let tide = TideBand::at(map, bank_phase);
    let wade = if tide == TideBand::Surge {
        WadeForecast::Refused
    } else if bank_phase <= last_start {
        WadeForecast::Finishes
    } else {
        WadeForecast::SweptBack
    };
    let (wait_ticks, margin_ticks) = if wade == WadeForecast::Finishes {
        (0, last_start - bank_phase)
    } else {
        (period - bank_phase, 0)
    };
    FordForecast {
        bank_phase,
        tide,
        wade,
        wait_ticks,
        margin_ticks,
        route_ticks: approach + water + exit,
    }
}

impl Player {
    fn arrive(&mut self, place: Place) {
        self.place = place;
        self.offset = PositionMm::default();
    }

    pub fn has_active_depot_trip(&self) -> bool {
        self.enrolled && self.place == Place::Depot && self.abandoned_claim.is_none()
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Repair {
    #[default]
    Seeking,
    Carrying {
        carrier: Actor,
        maker: Option<Actor>,
    },
    Open(Receipt),
}

#[derive(Clone, Default, Resource, Serialize)]
pub struct Valley {
    pub tick: u64,
    pub repair: Repair,
    players: [Player; 2],
    /// Reconstructed from the same command stream, outside the v1 hash format.
    #[serde(skip)]
    pub potter_routine: Routine,
    // Preserve the exact serialized state and replay digests of pre-release saves.
    #[serde(skip_serializing_if = "Option::is_none")]
    renewed_claim: Option<u64>,
}

impl Valley {
    pub fn carrier(&self) -> Option<Actor> {
        match self.repair {
            Repair::Carrying { carrier, .. } => Some(carrier),
            _ => None,
        }
    }
    /// Day, time of day and weather at this tick. Derived, so replay digests are unchanged.
    pub fn clock(&self) -> WorldClock {
        WorldClock::at_second(
            VALLEY_SEED,
            self.tick / u64::from(EXPEDITION_TICKS_PER_SECOND),
        )
    }
    pub fn claim(&self) -> u64 {
        self.renewed_claim.unwrap_or(1)
    }
    pub fn pickup_intent(&self) -> Intent {
        self.renewed_claim.map_or(Intent::Pickup, Intent::PickupAt)
    }
    pub fn delivery_intent(&self) -> Intent {
        self.renewed_claim
            .map_or(Intent::Deliver, Intent::DeliverAt)
    }
    pub fn player(&self, a: Actor) -> &Player {
        &self.players[a as usize]
    }
    fn preparing(&self, a: Actor) -> bool {
        let p = self.player(a);
        self.repair == Repair::Seeking && p.enrolled && p.place == Place::Town
    }
    /// Shared by both routes. The ford also needs a seal.
    fn can_depart(&self, a: Actor) -> bool {
        self.preparing(a) && self.player(a).offer_until.is_none()
    }
    /// Rebuild the witnessed event from the durable receipt, never a second event log.
    pub fn potter(&self) -> Npc {
        Npc {
            id: NpcId::Potter,
            personality: Personality::Patient,
            background: Background::RiverPotter,
            motivation: if matches!(self.repair, Repair::Open(_)) {
                Motivation::KeepCrossingSafe
            } else {
                Motivation::RestoreCrossing
            },
            memories: match self.repair {
                Repair::Open(r) => vec![Memory::WitnessedDelivery(r)],
                _ => vec![],
            },
        }
    }
    // The receipt is the potter's single witnessed event. A solo maker has both roles.
    pub fn memory(&self, a: Actor) -> &'static str {
        if let Some(Memory::WitnessedDelivery(r)) = self.potter().memories.first() {
            match (r.carrier == a, r.maker == Some(a)) {
                (true, true) => {
                    "I remember your stamp. You made the seal and brought me the crate."
                }
                (true, false) => "I remember you hauling that crate down the ridge.",
                (false, true) => "I remember your stamp on the seal that got the crate home.",
                _ => "The road is open. The inspection sign is across the bridge.",
            }
        } else {
            "Bring me the depot crate and I'll fit both ends of the bridge."
        }
    }
}

/// The potter's routine counts region ticks. Expedition ticks are twice as long.
fn region_tick(expedition_tick: u64) -> u64 {
    expedition_tick.saturating_mul(u64::from(TICKS_PER_SECOND / EXPEDITION_TICKS_PER_SECOND))
}

// One active movement in this local, turn-based adapter. Each occupied water
// tick checks the flood before moving, including the final step to safety.
#[derive(Resource)]
struct Travel {
    remaining_mm: u32,
    water: bool,
    swept: bool,
}
fn step(mut v: ResMut<Valley>, map: Res<Map>, mut t: ResMut<Travel>) {
    let phase = (v.tick % u64::from(map.0.period_ticks)) as u32;
    if t.water && phase >= map.0.surge_tick {
        t.swept = true;
        t.remaining_mm = 0;
    } else {
        t.remaining_mm = t.remaining_mm.saturating_sub(EXPEDITION_MM_PER_TICK);
    }
    v.tick += 1;
    let now = v.tick;
    if now.is_multiple_of(u64::from(EXPEDITION_TICKS_PER_SECOND)) {
        let potter = v.potter();
        let clock = v.clock();
        v.potter_routine
            .decide(&potter, None, &clock, region_tick(now), true);
    }
    for p in &mut v.players {
        if p.offer_until.is_some_and(|end| end <= now) {
            p.offer_until = None;
        }
    }
}

pub struct Game {
    world: World,
    interaction_zone: Collider,
    replies: BTreeMap<(Actor, u64), (Intent, Outcome)>,
}

impl Game {
    pub fn new() -> Result<Self, &'static str> {
        // Advance the fixed schedule explicitly so replay never reads a wall clock.
        // Only the ECS world and schedule are needed. Unlike an App this can
        // also live inside the zone's authoritative Atlas resource.
        let mut world = World::new();
        world.insert_resource(Map(ValleyMap::parse(CONTENT)?));
        world.init_resource::<Valley>();
        let mut schedule = Schedule::new(FixedUpdate);
        schedule.add_systems(step);
        world.add_schedule(schedule);
        Ok(Self {
            world,
            interaction_zone: Collider::ball(INTERACTION_RADIUS_M),
            replies: BTreeMap::new(),
        })
    }
    pub fn valley(&self) -> &Valley {
        self.world.resource()
    }
    fn map(&self) -> &ValleyMap {
        &self.world.resource::<Map>().0
    }
    fn state(&mut self) -> Mut<'_, Valley> {
        self.world.resource_mut()
    }
    fn player_mut(&mut self, a: Actor) -> Mut<'_, Player> {
        self.state().map_unchanged(|v| &mut v.players[a as usize])
    }
    pub fn phase(&self) -> u32 {
        (self.valley().tick % u64::from(self.map().period_ticks)) as u32
    }
    /// Length of the validated map's tide period, in expedition ticks.
    pub fn period_ticks(&self) -> u32 {
        self.map().period_ticks
    }
    pub fn until_ebb(&self) -> u32 {
        self.map().period_ticks - self.phase()
    }
    pub fn tide(&self) -> &'static str {
        TideBand::at(self.map(), self.phase()).label()
    }
    /// Forecast for a ford departure this actor could make now. None whenever
    /// `Ford` would be rejected. Reading it changes nothing.
    pub fn ford_preview(&self, actor: Actor) -> Option<FordForecast> {
        let v = self.valley();
        (v.can_depart(actor) && v.player(actor).seal.is_some())
            .then(|| ford_forecast(self.map(), self.phase()))
    }
    fn advance(&mut self, mm: u32, water: bool) -> bool {
        self.world.insert_resource(Travel {
            remaining_mm: mm,
            water,
            swept: false,
        });
        while self.world.resource::<Travel>().remaining_mm > 0 {
            self.world.run_schedule(FixedUpdate);
        }
        !self.world.remove_resource::<Travel>().unwrap().swept
    }
    pub fn retry(&self, c: Command) -> Option<Outcome> {
        self.replies.get(&(c.actor, c.id)).map(|&(intent, reply)| {
            if c.action == intent {
                reply
            } else {
                Err("Operation ID already used for a different action")
            }
        })
    }
    /// Highest operation ID this actor has recorded, including rejections.
    pub(crate) fn last_id(&self, actor: Actor) -> Option<u64> {
        let mut used = self.replies.range((actor, 0)..=(actor, u64::MAX));
        used.next_back().map(|(&(_, id), _)| id)
    }
    pub fn submit(&mut self, c: Command) -> Outcome {
        if let Some(reply) = self.retry(c) {
            return reply;
        }
        let key = (c.actor, c.id);
        let reply = self.apply(c.actor, c.action);
        self.replies.insert(key, (c.action, reply));
        reply
    }
    fn apply(&mut self, a: Actor, action: Intent) -> Outcome {
        use Intent::*;
        use Place::*;
        let v = self.valley();
        // Bind the operation to the claim seen when the command was created.
        // Never rebind a delayed command to the current carrier's new trip.
        let expected = match action {
            Pickup | Deliver => Some(1),
            PickupAt(id) | DeliverAt(id) | Release(id) => Some(id),
            _ => None,
        };
        if expected.is_some_and(|id| id != v.claim()) {
            return Err("That crate claim has expired. Check the board.");
        }
        let p = *v.player(a);
        let other = *v.player(a.other());
        let seeking = v.repair == Repair::Seeking;
        let preparing = v.preparing(a);
        match action {
            Move(delta) => {
                terrain::validate_move(delta, EXPEDITION_MM_PER_TICK)?;
                let next = PositionMm(std::array::from_fn(|i| p.offset.0[i] + i32::from(delta[i])));
                // Keep free movement within reach of this fixture's current interaction.
                // Only route commands can cross the water or change anchors.
                let point = Vect::from_array(next.metres());
                if !self.interaction_zone.contains_local_point(point) {
                    return Err("Outside interaction range");
                }
                self.player_mut(a).offset = next;
                self.advance(EXPEDITION_MM_PER_TICK, false);
            }
            Join if seeking && p.place == Town && !p.enrolled => self.player_mut(a).enrolled = true,
            Cache if preparing && !p.claimed => {
                let mut player = self.player_mut(a);
                player.claimed = true;
                player.ingredients = true;
            }
            Craft if preparing && p.ingredients && p.seal.is_none() => {
                let mut player = self.player_mut(a);
                player.ingredients = false;
                player.seal = Some(a);
            }
            Offer
                if preparing
                    && p.seal.is_some()
                    && p.offer_until.is_none()
                    && other.enrolled
                    && other.place == Town
                    && other.seal.is_none() =>
            {
                let end = v.tick + OFFER_TICKS;
                self.player_mut(a).offer_until = Some(end);
            }
            Take if preparing
                && p.seal.is_none()
                && other.place == Town
                && other.offer_until.is_some() =>
            {
                self.player_mut(a).seal = other.seal;
                self.player_mut(a.other()).seal = None;
                self.player_mut(a.other()).offer_until = None;
            }
            Cancel if p.offer_until.is_some() => self.player_mut(a).offer_until = None,
            Cancel if other.offer_until.is_some() => self.player_mut(a.other()).offer_until = None,
            Wait(n) if n > 0 && n <= self.map().period_ticks => {
                self.advance(n * EXPEDITION_MM_PER_TICK, false);
            }
            Ridge | Ford if v.can_depart(a) => {
                if action == Ford && p.seal.is_none() {
                    return Err("Craft or take a seal before approaching the ford");
                }
                self.player_mut(a.other()).offer_until = None;
                let (mm, to) = if action == Ridge {
                    (self.map().ridge_mm, Depot)
                } else {
                    (self.map().approach_mm(), Bank)
                };
                self.advance(mm, false);
                self.player_mut(a).arrive(to);
            }
            Wade if seeking && p.place == Bank && p.seal.is_some() => {
                let map = self.map();
                if self.phase() >= map.surge_tick {
                    return Err("Surge! Wait for the ebb");
                }
                let exit = map.ford_mm - map.water_mm - map.approach_mm();
                if !self.advance(map.water_mm, true) {
                    return Ok(Effect::SweptBack);
                }
                self.advance(exit, false);
                let mut player = self.player_mut(a);
                player.stamp = player.seal.take();
                player.arrive(Depot);
            }
            Pickup | PickupAt(_) if seeking && p.has_active_depot_trip() => {
                let mut state = self.state();
                state.repair = Repair::Carrying {
                    carrier: a,
                    maker: p.stamp,
                };
                for player in &mut state.players {
                    player.offer_until = None;
                }
            }
            Release(id) => {
                if v.carrier() != Some(a) {
                    return Err("Only the current carrier can release the crate.");
                }
                let next = id.checked_add(1).ok_or("No more claims available")?;
                let mut state = self.state();
                state.repair = Repair::Seeking;
                state.renewed_claim = Some(next);
                let player = &mut state.players[a as usize];
                player.stamp = None;
                player.abandoned_claim = (player.place == Depot).then_some(id);
                return Ok(Effect::Released);
            }
            Home if matches!(p.place, Depot | Bank) => {
                let mm = if p.place == Depot {
                    self.map().ridge_mm
                } else {
                    self.map().approach_mm()
                };
                self.advance(mm, false);
                let mut player = self.player_mut(a);
                player.arrive(Town);
                player.stamp = None;
                player.abandoned_claim = None;
            }
            Deliver | DeliverAt(_) => {
                if let Repair::Open(r) = v.repair {
                    return Ok(Effect::Repaired(r));
                }
                let Repair::Carrying { carrier, maker } = v.repair else {
                    return Err("The crate is still at the depot");
                };
                if carrier != a || p.place != Town {
                    return Err("The carrier must bring the crate home first");
                }
                let receipt = Receipt {
                    carrier,
                    maker,
                    tick: v.tick,
                };
                let clock = v.clock();
                let mut state = self.state();
                state.repair = Repair::Open(receipt);
                let met = region_tick(receipt.tick);
                state
                    .potter_routine
                    .meet(carrier as usize, true, met, &clock);
                if let Some(helper) = maker.filter(|&actor| actor != carrier) {
                    state
                        .potter_routine
                        .meet(helper as usize, true, met, &clock);
                }
                for player in &mut state.players {
                    player.seal = None;
                    player.stamp = None;
                    player.ingredients = false;
                }
                return Ok(Effect::Repaired(receipt));
            }
            Cross if matches!(v.repair, Repair::Open(_)) && matches!(p.place, Town | FarSign) => {
                self.advance(self.map().bridge_mm, false);
                let mut player = self.player_mut(a);
                player.arrive(if p.place == Town { FarSign } else { Town });
                if player.inspection == Inspection::Unseen {
                    player.inspection = Inspection::Available;
                }
            }
            Inspect if p.place == FarSign && p.inspection == Inspection::Available => {
                self.player_mut(a).inspection = Inspection::Accepted
            }
            Check if p.place == FarSign && p.inspection == Inspection::Accepted => {
                self.player_mut(a).inspection = Inspection::Checked
            }
            File if p.place == Town && p.inspection == Inspection::Checked => {
                self.player_mut(a).inspection = Inspection::Filed;
                return Ok(Effect::Filed);
            }
            _ => return Err("Unavailable here. Read the board for your next step."),
        }
        Ok(Effect::Progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_incompatible_or_impassable_content() {
        for source in [
            CONTENT.replace("\"seed\": 42", "\"seed\": 99"),
            CONTENT.replace("27000", "405000"),
            CONTENT.replace("360", "450"),
            CONTENT.replace("27000", "60000"),
        ] {
            assert!(ValleyMap::parse(&source).is_err());
        }
    }

    #[test]
    fn ford_forecast_rounds_each_leg_like_real_travel() {
        for (ford_mm, water_mm, legs) in [
            ("405000", "27000", [1260, 180, 1260]),
            ("405001", "27000", [1260, 180, 1261]),
            ("405301", "27000", [1261, 180, 1262]),
            ("404999", "27000", [1260, 180, 1260]),
            ("405000", "27001", [1260, 181, 1260]),
            ("405002", "27001", [1260, 181, 1261]),
        ] {
            let source = CONTENT
                .replace("405000", ford_mm)
                .replace("27000", water_mm);
            let map = ValleyMap::parse(&source).unwrap();
            let period = map.period_ticks;
            let last_start = map.surge_tick - legs[1];
            for bank in [0, last_start, last_start + 1, 359, 360, period - 1] {
                let town = (bank + period - legs[0] % period) % period;
                let mut g = Game::new().unwrap();
                g.world
                    .insert_resource(Map(ValleyMap::parse(&source).unwrap()));
                for action in [Intent::Join, Intent::Cache, Intent::Craft] {
                    g.apply(Actor::A, action).unwrap();
                }
                g.state().tick = u64::from(town);
                let forecast = g.ford_preview(Actor::A).unwrap();
                assert_eq!(forecast.route_ticks, legs.iter().sum::<u32>());
                g.apply(Actor::A, Intent::Ford).unwrap();
                assert_eq!((forecast.bank_phase, g.phase()), (bank, bank));
                assert_eq!(forecast.tide.label(), g.tide());
                let expected = match g.apply(Actor::A, Intent::Wade) {
                    Ok(Effect::Progress) => WadeForecast::Finishes,
                    Ok(Effect::SweptBack) => WadeForecast::SweptBack,
                    Err("Surge! Wait for the ebb") => WadeForecast::Refused,
                    other => panic!("{other:?}"),
                };
                assert_eq!(forecast.wade, expected, "{ford_mm} {water_mm} {bank}");
                if expected == WadeForecast::Finishes {
                    assert_eq!(
                        g.valley().tick,
                        u64::from(town) + u64::from(forecast.route_ticks)
                    );
                }
            }
        }
    }

    #[test]
    fn warmed_ford_forecast_allocates_nothing() {
        let mut g = Game::new().unwrap();
        for action in [Intent::Join, Intent::Cache, Intent::Craft] {
            g.apply(Actor::A, action).unwrap();
        }
        let map = g.map();
        let read = || {
            for phase in 0..map.period_ticks {
                std::hint::black_box(ford_forecast(map, std::hint::black_box(phase)));
            }
            g.ford_preview(Actor::A)
        };
        let warm = read();
        let (again, used) = heap::allocated(read);
        assert_eq!(used, heap::Allocated::default());
        assert!(warm.is_some());
        assert_eq!(again, warm);
        // `ford_preview` passes a phase below the period. A phase decoded from
        // a board may not be, so check that the largest one wraps.
        assert_eq!(
            ford_forecast(map, u32::MAX),
            ford_forecast(map, u32::MAX % map.period_ticks)
        );
    }

    /// `cargo test --release -p elnath_sim --lib ford_forecast_profile -- --ignored --nocapture`
    #[test]
    #[ignore = "opt-in wall-clock profile, use --release --nocapture"]
    fn ford_forecast_profile() {
        use std::{hint::black_box, time::Instant};
        const ROUNDS: usize = 21;
        const PERIODS_PER_ROUND: u32 = 10_000;

        fn profile(name: &str, period: u32, mut call: impl FnMut(u32)) {
            let calls = PERIODS_PER_ROUND * period;
            let mut round = || {
                let start = Instant::now();
                for _ in 0..PERIODS_PER_ROUND {
                    (0..period).for_each(&mut call);
                }
                start.elapsed().as_secs_f64() * 1e9 / f64::from(calls)
            };
            round(); // Warm up.
            let mut ns = [0.0; ROUNDS];
            let ((), used) = heap::allocated(|| ns.fill_with(&mut round));
            assert_eq!(used, heap::Allocated::default());
            ns.sort_by(f64::total_cmp);
            println!(
                "{name}: {ROUNDS} rounds of {calls} calls, ns/call min {:.2} median {:.2} max {:.2}, 0 allocations",
                ns[0],
                ns[ROUNDS / 2],
                ns[ROUNDS - 1]
            );
        }

        let mut g = Game::new().unwrap();
        for action in [Intent::Join, Intent::Cache, Intent::Craft] {
            g.apply(Actor::A, action).unwrap();
        }
        assert!(g.ford_preview(Actor::A).is_some());
        let (map, period) = (g.map(), g.period_ticks());
        profile("ford_forecast", period, |phase| {
            black_box(ford_forecast(black_box(map), black_box(phase)));
        });
        profile("ford_preview", period, |_| {
            black_box(black_box(&g).ford_preview(black_box(Actor::A)));
        });
    }
}
