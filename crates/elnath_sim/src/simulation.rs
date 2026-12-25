//! Continuous region simulation. Actor slots and settlement order are stable across ticks.
use crate::{
    Biome, BuildingKind, DAY_TICKS, Event, Goal, HeardFrom, Intent, Inventory, Item, ItemKind,
    ListingId, LocalEvent, LotId, MAX_RESIDENT_SUPPLIES, MM_PER_TICK, NpcId, PositionMm, Region,
    Routine, Skill, Skills, TICKS_PER_SECOND, VerifiedBundle, WorldBundle, WorldClock,
    craft::{BARTER_COST, BUY_COST, Crafter, Task, ground_covered},
    digest,
    events::{LocalEvents, SHORTAGE_GIFT_RELIEF},
    hitbox::{self, Hit, Swing, Target},
    market::{Market, MarketConfig, MarketParticipant, OrderBook, OrderCommand, OrderOutcome},
    npc_memory::{
        GOSSIP_HEARING_RADIUS_MM, GOSSIP_INTERVAL_TICKS, MemoryEvent, MemorySubject,
        ResidentMemoryBank,
    },
    obstacle::{CLEARANCE_MM, EMBEDDED_MM, Obstacles},
    route::{Navigator, RouteMemo},
    seal,
    shore::Shore,
    terrain::{Body, Terrain, validate_move},
    trail::{Setting, Trail},
};
use crate::{NpcDecisionSource, routine::DecisionTime};
use elnath_core::Resident as Profile;
use elnath_worldgen::NavBake;
use serde::{Deserialize, Serialize};
use serde_json::value::{RawValue, to_raw_value};
use std::{borrow::Cow, collections::HashMap, sync::OnceLock};

/// Schema 5 adds directed trust, reputation and boundaries, hearsay and the
/// settlement's event state. Schema 4 added each actor's inventory, skills and
/// task, resident skills and gift memories, and assumed solid buildings. Schema 3
/// had none of them and let bodies stand inside houses. Schema 2 counted 30 Hz
/// ticks. All earlier formats are rejected.
pub const CHECKPOINT_SCHEMA: u32 = 5;
pub(crate) const MAX_ACTORS: usize = 1_000_000;
const WALK_MM_PER_SECOND: u64 = 2_250;
const ARRIVAL_MM: i64 = 500;
/// Residents work at a bench this far from the workplace's +X wall and gather
/// on a plot this far from their home's +Z wall, past the door.
const BENCH_GAP_MM: i32 = 1_000;
const PLOT_GAP_MM: i32 = 2_500;
const EXPLORE_MM: i32 = 5_000;
/// Players greet, help and gift within this distance of a resident.
const INTERACTION_REACH_MM: i64 = 2_000;
/// Players craft within this distance of a workshop wall.
const STATION_REACH_MM: i64 = 1_500;
const EDGE_MARGIN_MM: i32 = 350;
/// Standing places around the plaza centre, shared by resident slot modulo eight.
const PLAZA_RING_MM: [[i32; 2]; 8] = [
    [1_200, 0],
    [849, 849],
    [0, 1_200],
    [-849, 849],
    [-1_200, 0],
    [-849, -849],
    [0, -1_200],
    [849, -849],
];
const AT_LOT_MM: i64 = 800;
const AT_PLAZA_MM: i64 = 2_400;
/// Plaza partners rotate after this many seconds.
const CHAT_ROTATION_SECONDS: u64 = 5;

/// One semantic action per connected actor per fixed tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum RegionIntent {
    Move([i16; 3]),
    Greet(NpcId),
    Help(NpcId),
    /// Gather the raw material of the ground underfoot. Hold for the task's duration.
    Gather,
    /// Craft at a workshop of the recipe's kind. Hold for the task's duration.
    Craft(ItemKind),
    /// Give the item in this inventory slot to a resident within reach.
    Gift(NpcId, usize),
    /// Consume a dose from this inventory slot once.
    UseItem(usize),
    /// One flooded-road turn. The Atlas binds the actor to the seat.
    Expedition {
        id: u64,
        action: Intent,
    },
    /// Trade two specific raw slots for one different raw material at the
    /// stall. Hold for the task's duration.
    Barter {
        payment: [usize; BARTER_COST],
        wanted: ItemKind,
    },
    /// Trade three specific raw slots for the exact piece displayed at the
    /// stall. The seller remembers the material in the first one.
    Buy {
        payment: [usize; BUY_COST],
        listing: ListingId,
    },
    /// Spend stamina on a short invulnerable burst toward this X/Z direction
    /// of any nonzero length. It runs to its end by itself. Until then `Move`
    /// is accepted but does not steer, and after it only `Move` is accepted
    /// until the recovery ends.
    Dodge([i16; 2]),
}

impl TryFrom<Intent> for RegionIntent {
    type Error = &'static str;
    fn try_from(value: Intent) -> Result<Self, Self::Error> {
        match value {
            Intent::Move(delta) => Ok(Self::Move(delta)),
            _ => Err("Expedition action requires a valley"),
        }
    }
}

/// Home and workplace count as indoors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Whereabouts {
    Home,
    Workplace,
    Plaza,
    Outdoors,
}

impl Whereabouts {
    pub fn indoors(self) -> bool {
        matches!(self, Self::Home | Self::Workplace)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Resident {
    /// Name, traits, history, daily drive and lots from the region bundle.
    pub profile: Profile,
    pub routine: Routine,
    home: PositionMm,
    workplace: PositionMm,
    skills: Skills,
    body: Body,
}

/// Where one resident stands for each errand. Derived from the bundle, never
/// saved, and always clear of every building.
#[derive(Clone, Copy)]
struct Places {
    /// Rest, shelter and spawn: outside the home's +Z wall.
    door: [i32; 2],
    bench: [i32; 2],
    plot: [i32; 2],
    /// The skill a finished piece of work trains.
    trade: Skill,
    errands: Errands,
}

/// Where each errand of one resident ends. Only a call from an actor leads
/// anywhere else, so nothing here is worked out again while they walk.
#[derive(Clone, Copy)]
struct Errands {
    work: [i32; 2],
    gather: [i32; 2],
    rest: [i32; 2],
    socialize: [i32; 2],
    /// One lookout after the other.
    explore: [[i32; 2]; 4],
}

/// What every resident steers by this tick.
struct Scene<'a> {
    actors: &'a [Body],
    obstacles: &'a Obstacles,
    navigator: &'a Navigator,
    width: i32,
    stride_mm: i32,
}

fn offset(from: PositionMm, [dx, dz]: [i32; 2]) -> [i32; 2] {
    let [x, _, z] = from.0;
    [x + dx, z + dz]
}

fn xz(at: PositionMm) -> [i32; 2] {
    offset(at, [0; 2])
}

fn within(a: PositionMm, [x, z]: [i32; 2], reach_mm: i64) -> bool {
    let (dx, dz) = (
        i128::from(a.0[0]) - i128::from(x),
        i128::from(a.0[2]) - i128::from(z),
    );
    let r = i128::from(reach_mm);
    dx * dx + dz * dz <= r * r
}

impl Resident {
    pub fn position(&self) -> PositionMm {
        self.body.position
    }
    /// Base of the lot named by `profile.home`.
    pub fn home(&self) -> PositionMm {
        self.home
    }
    /// Base of the lot named by `profile.workplace`.
    pub fn workplace(&self) -> PositionMm {
        self.workplace
    }
    /// Foraging from gathering, the workplace's trade from finished goods and
    /// athletics from walking.
    pub fn skills(&self) -> &Skills {
        &self.skills
    }

    fn destination(&self, places: &Places, scene: &Scene) -> [i32; 2] {
        let errands = &places.errands;
        match self.routine.goal {
            Goal::Work => errands.work,
            Goal::Gather => errands.gather,
            Goal::Rest => errands.rest,
            Goal::Socialize => match self.routine.responding_to {
                Some(actor) => {
                    let caller = xz(scene.actors[actor].position);
                    standing_place(scene.obstacles, scene.width, caller)
                }
                None => errands.socialize,
            },
            Goal::Explore => {
                let visits = self.routine.completed[Goal::Explore as usize];
                errands.explore[visits as usize % errands.explore.len()]
            }
        }
    }

    /// This tick's step toward `goal`, which is farther than [`ARRIVAL_MM`].
    fn steering(&self, goal: [i32; 2], scene: &Scene, memo: &mut RouteMemo) -> [i16; 3] {
        let from = xz(self.body.position);
        // Along the navigation grid when something is in the way, or around
        // buildings one corner at a time where the grid has no route.
        let obstacles = scene.obstacles;
        let mut next = obstacles
            .step_clear(from)
            .or_else(|| scene.navigator.next(obstacles, memo, from, goal))
            .unwrap_or_else(|| obstacles.waypoint(from, goal));
        if next == from {
            next = goal;
        }
        let (dx, dz) = (i64::from(next[0] - from[0]), i64::from(next[1] - from[1]));
        let distance = (dx * dx + dz * dz).isqrt().max(1);
        // Never past the waypoint: the way on may only open from there.
        let stride_mm = i64::from(scene.stride_mm).min(distance);
        [
            (dx * stride_mm / distance) as i16,
            0,
            (dz * stride_mm / distance) as i16,
        ]
    }
}

/// The nearest place to `target` inside the terrain margin and clear of buildings.
fn standing_place(obstacles: &Obstacles, width: i32, target: [i32; 2]) -> [i32; 2] {
    obstacles.clear_of(target.map(|v| v.clamp(EDGE_MARGIN_MM, width - EDGE_MARGIN_MM)))
}

/// Where new actors and the market stall stand: open ground nearest the
/// settlement centre. The generator leaves the centre of a region without a
/// settlement at its midpoint, which may be a lake. Then the nearest dry sample
/// inside the border is used, gentle ground before steep. A region without one
/// keeps its centre, and so does a centre off the terrain, which
/// `Terrain::spawn` rejects.
fn spawn_place(region: &Region, terrain: &Terrain) -> [i32; 2] {
    let obstacles = &terrain.obstacles;
    let centre = obstacles.clear_of(xz(region.settlement.centre));
    if !terrain.contains(PositionMm([centre[0], 0, centre[1]])) {
        return centre;
    }
    let side = usize::from(region.side);
    let spacing = region.spacing_mm as i32;
    let [x, z] = centre.map(|mm| ((mm + spacing / 2) / spacing) as usize);
    if region.water_mm[z * side + x].is_none() {
        return centre;
    }
    // The slope limit of the navigation grid.
    let steep = |i: usize| {
        [i - side, i - 1, i + 1, i + side]
            .iter()
            .any(|&j| region.heights_mm[i].abs_diff(region.heights_mm[j]) > region.spacing_mm / 2)
    };
    let inner = 1..side - 1;
    inner
        .clone()
        .flat_map(|z| inner.clone().map(move |x| (z * side + x, [x, z])))
        .filter(|&(i, _)| region.water_mm[i].is_none())
        .map(|(i, at)| (i, at.map(|sample| sample as i32 * spacing)))
        .filter(|&(_, at)| obstacles.clear_of(at) == at)
        // The first row-major sample wins a tie.
        .min_by_key(|&(i, [x, z])| {
            let [dx, dz] = [x - centre[0], z - centre[1]].map(i64::from);
            (steep(i), dx * dx + dz * dz)
        })
        .map_or(centre, |(_, at)| at)
}

/// The raw material found at each height sample, row-major like the region.
fn materials(region: &Region) -> Vec<ItemKind> {
    const BIOMES: [Biome; 4] = [Biome::Grass, Biome::Dirt, Biome::Rock, Biome::Snow];
    let dominant = |weights: &[u8; 4]| {
        // The first channel wins a tie.
        let strongest = (0..4).rev().max_by_key(|&channel| weights[channel]);
        ItemKind::gathered(BIOMES[strongest.unwrap_or(0)])
    };
    region.biome_weights.iter().map(dominant).collect()
}

/// The material of the sample nearest `at`.
fn material_at(materials: &[ItemKind], side: i32, spacing_mm: i32, at: PositionMm) -> ItemKind {
    let sample =
        |v: i32| ((v.saturating_add(spacing_mm / 2)) / spacing_mm).clamp(0, side - 1) as usize;
    let [x, _, z] = at.0;
    materials[sample(z) * side as usize + sample(x)]
}

/// Walking distance for the tick that ends at `next`. The walking speed is
/// not a whole number of millimetres per 60 Hz tick, so strides alternate and
/// add up to exactly [`WALK_MM_PER_SECOND`] over every second.
fn stride_mm(next: u64) -> i32 {
    let rate = u64::from(TICKS_PER_SECOND);
    let phase = next % rate;
    let covered = |ticks: u64| ticks * WALK_MM_PER_SECOND / rate;
    (covered(phase + 1) - covered(phase)) as i32
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    schema: u32,
    region_hash: String,
    tick: u64,
    clock: WorldClock,
    actors: Vec<Body>,
    /// One per actor, in actor order.
    crafters: Vec<Crafter>,
    residents: Vec<Resident>,
    events: LocalEvents,
    #[serde(default, skip_serializing_if = "Market::is_empty")]
    market: Market,
    #[serde(default, skip_serializing_if = "ResidentMemoryBank::is_empty")]
    npc_memories: ResidentMemoryBank,
    #[serde(default, skip_serializing_if = "OrderBook::is_empty")]
    order_book: OrderBook,
}

/// See [`converse`].
#[derive(Default)]
struct Crowd {
    gathered: Vec<usize>,
    told: Vec<(usize, HeardFrom)>,
}

pub struct Simulation {
    terrain: Terrain,
    region: crate::RegionId,
    plaza: PositionMm,
    /// One per resident, in resident order.
    places: Vec<Places>,
    /// Baked from the bundle and never saved.
    navigator: Navigator,
    /// One per resident, in resident order. Never saved: see [`RouteMemo`].
    routes: Vec<RouteMemo>,
    materials: Vec<ItemKind>,
    shore: Shore,
    side: i32,
    spacing_mm: i32,
    // Lookup only. Hash table iteration never orders decisions or serialization.
    slots: HashMap<NpcId, usize>,
    /// Steps taken before. Never saved: see [`Trail`].
    trail: Trail,
    /// Working space for one second at the plaza. Never saved, and empty of
    /// meaning between ticks.
    crowd: Crowd,
    /// Where a new actor stands. An actor away in another region is parked here.
    spawn: Body,
    /// JSON of the parts of `state` that rarely change. Never saved.
    encoded: Fragments,
    state: State,
}

/// The JSON of one part of a region's state, made on demand.
#[derive(Default)]
struct Fragment(OnceLock<Box<RawValue>>);

impl Fragment {
    fn get(&self, part: &impl Serialize) -> serde_json::Result<&RawValue> {
        if let Some(json) = self.0.get() {
            return Ok(json);
        }
        let json = to_raw_value(part)?;
        Ok(self.0.get_or_init(|| json))
    }

    /// Whatever changes the part calls this in the same breath.
    fn clear(&mut self) {
        self.0.take();
    }
}

/// Residents decide, and the settlement's events and stall move, once a second.
/// Between those ticks only somebody a player deals with changes, so an occupied
/// region encodes the rest once a second instead of every tick. Bodies and
/// skills change with every stride and are never kept here.
/// [`Simulation::delta`] and [`Simulation::save`] do not read this.
#[derive(Default)]
struct Fragments {
    /// One per resident, in resident order.
    routines: Vec<Fragment>,
    events: Fragment,
    market: Fragment,
    npc_memories: Fragment,
    order_book: Fragment,
}

impl Fragments {
    fn new(residents: usize) -> Self {
        Self {
            routines: (0..residents).map(|_| Fragment::default()).collect(),
            ..Self::default()
        }
    }

    /// A second passed: every routine, the events and perhaps the stall moved.
    fn clear_second(&mut self) {
        self.routines.iter_mut().for_each(Fragment::clear);
        self.events.clear();
        self.market.clear();
    }
}

/// [`RegionDelta`] over [`Fragments`]. Field for field it encodes to the same bytes.
#[derive(Serialize)]
pub(crate) struct EncodedDelta<'a> {
    region_hash: &'a str,
    tick: u64,
    residents: Vec<EncodedResident<'a>>,
    events: &'a RawValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    market: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    npc_memories: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    order_book: Option<&'a RawValue>,
}

#[derive(Serialize)]
struct EncodedResident<'a> {
    routine: &'a RawValue,
    skills: &'a Skills,
    body: &'a Body,
}

/// A resident's saved state without the profile and lots the seed regenerates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResidentDelta<'a> {
    routine: Cow<'a, Routine>,
    skills: Skills,
    body: Body,
}

/// Borrowed reference or boxed owned value, keeping [`RegionDelta`] small even
/// when optional region subsystems are attached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RefOrBox<'a, T> {
    Borrowed(&'a T),
    Owned(Box<T>),
}

impl<T> std::ops::Deref for RefOrBox<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        match self {
            Self::Borrowed(v) => v,
            Self::Owned(v) => v,
        }
    }
}

impl<T: Clone> RefOrBox<'_, T> {
    fn into_owned(self) -> T {
        match self {
            Self::Borrowed(v) => v.clone(),
            Self::Owned(v) => *v,
        }
    }

    fn into_static(self) -> RefOrBox<'static, T> {
        match self {
            Self::Borrowed(v) => RefOrBox::Owned(Box::new(v.clone())),
            Self::Owned(v) => RefOrBox::Owned(v),
        }
    }
}

impl<T: Serialize> Serialize for RefOrBox<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (**self).serialize(serializer)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for RefOrBox<'_, T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(deserializer).map(|v| Self::Owned(Box::new(v)))
    }
}

/// Everything one region holds that its seed does not: its last simulated
/// tick, each resident's routine, skills and body, and the settlement's
/// events. No terrain, profile or lot is in here, only the digest of the
/// bundle this state was simulated on. It borrows from a loaded region and
/// owns what a save or an unloaded region holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegionDelta<'a> {
    pub region_hash: Cow<'a, str>,
    pub tick: u64,
    residents: Vec<ResidentDelta<'a>>,
    events: Cow<'a, LocalEvents>,
    #[serde(default, skip_serializing_if = "Market::is_empty")]
    pub(crate) market: Cow<'a, Market>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) npc_memories: Option<RefOrBox<'a, ResidentMemoryBank>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) order_book: Option<RefOrBox<'a, OrderBook>>,
}

impl RegionDelta<'_> {
    /// See [`Routine::clamp_supplies`]. Returns whether any store shrank.
    pub fn clamp_supplies(&mut self) -> bool {
        self.residents.iter_mut().fold(false, |any, resident| {
            let over = resident.routine.supplies > MAX_RESIDENT_SUPPLIES;
            any | (over && resident.routine.to_mut().clamp_supplies())
        })
    }

    #[cfg(test)]
    pub fn supplies_mut(&mut self) -> impl Iterator<Item = &mut u16> {
        let residents = self.residents.iter_mut();
        residents.map(|resident| &mut resident.routine.to_mut().supplies)
    }

    pub fn into_owned(self) -> RegionDelta<'static> {
        let residents = self.residents.into_iter().map(|resident| ResidentDelta {
            routine: Cow::Owned(resident.routine.into_owned()),
            skills: resident.skills,
            body: resident.body,
        });
        RegionDelta {
            region_hash: Cow::Owned(self.region_hash.into_owned()),
            tick: self.tick,
            residents: residents.collect(),
            events: Cow::Owned(self.events.into_owned()),
            market: Cow::Owned(self.market.into_owned()),
            npc_memories: self.npc_memories.map(RefOrBox::into_static),
            order_book: self.order_book.map(RefOrBox::into_static),
        }
    }
}

/// Whether the stall takes the piece this resident may finish this second. See
/// [`Market::has_turn`]. It goes through every peer, so only somebody about to
/// finish one is looked up. Nobody else's decision reads the answer.
fn stall_turn(
    residents: &[Resident],
    places: &[Places],
    slot: usize,
    tick: u64,
    market: &Market,
) -> bool {
    if !residents[slot].routine.finishing_goods() {
        return false;
    }
    let trade = places[slot].trade;
    let made = |resident: &Resident| resident.routine.goods_made;
    let peers = residents.iter().zip(places);
    let output = peers.filter(|(_, at)| at.trade == trade);
    market.has_turn(
        trade,
        tick,
        made(&residents[slot]),
        output.map(|(peer, _)| made(peer)),
    )
}

/// One resident's once-a-second decision and the practice it earns. `room` is
/// their [`stall_turn`]. Returns whether the resident spent the last second
/// standing at the plaza.
#[allow(clippy::too_many_arguments)]
fn decide(
    resident: &mut Resident,
    trade: Skill,
    arrived: bool,
    time: DecisionTime<'_>,
    events: &mut LocalEvents,
    source: &mut NpcDecisionSource<'_>,
    market: &mut Market,
    room: bool,
) -> bool {
    let DecisionTime {
        local,
        clock,
        tick: next,
    } = time;
    let routine = &mut resident.routine;
    let gathered = arrived && routine.goal == Goal::Socialize && routine.responding_to.is_none();
    let profile = &resident.profile;
    let done = (routine.completed, routine.supplies, routine.goods_made);
    let secondary = Some(profile.secondary_trait);
    routine.decide_amid(time, profile, secondary, arrived, room, source);
    if routine.completed[Goal::Gather as usize] != done.0[Goal::Gather as usize] {
        resident.skills.practise(Skill::Foraging);
        if local == Some(LocalEvent::SupplyShortage) {
            events.relieve(1);
            routine.remember(clock, Event::RelievedShortage);
        }
    }
    // Without a turn at the stall the session is practice. Skill and the daily
    // round keep their pace, and neither material nor a finished piece is lost.
    let practised = routine.completed[Goal::Work as usize] != done.0[Goal::Work as usize];
    if routine.goods_made != done.2 {
        market.stock(resident, trade, next);
    }
    if practised && done.1 > 0 {
        resident.skills.practise(trade);
    }
    gathered
}

/// One second of plaza talk among `gathered`. Linear in the crowd: each
/// resident talks to the neighbour a rotating number of places ahead and to
/// the one who chose them.
fn converse(
    residents: &mut [Resident],
    gathered: &[usize],
    told: &mut Vec<(usize, HeardFrom)>,
    next: u64,
    clock: &WorldClock,
) {
    let crowd = gathered.len();
    if crowd < 2 {
        return;
    }
    let second = next / u64::from(TICKS_PER_SECOND);
    let shift = 1 + (second / CHAT_ROTATION_SECONDS % (crowd as u64 - 1)) as usize;
    for (i, &slot) in gathered.iter().enumerate() {
        let ahead = gathered[(i + shift) % crowd];
        let behind = gathered[(i + crowd - shift) % crowd];
        let routine = &mut residents[slot].routine;
        routine.chat(ahead, next, clock);
        if behind != ahead {
            routine.chat(behind, next, clock);
        }
    }
    // Each resident may tell each partner one thing. All of it is chosen
    // before any of it is heard, so news travels one telling a second.
    for (i, &slot) in gathered.iter().enumerate() {
        let ahead = gathered[(i + shift) % crowd];
        let behind = gathered[(i + crowd - shift) % crowd];
        let routine = &residents[slot].routine;
        let partners = [Some(ahead), (behind != ahead).then_some(behind)];
        for partner in partners.into_iter().flatten() {
            if let Some(news) = routine.tell(slot, partner, next, clock) {
                told.push((partner, news));
            }
        }
    }
    for (listener, news) in told.drain(..) {
        residents[listener].routine.hear(listener, news);
    }
}

/// Part of every store spoils on the tick a day ends. That tick is always a
/// whole second, so [`Simulation::step`] and a skipped night agree.
fn spoil_at_midnight(residents: &mut [Resident], next: u64) {
    if next.is_multiple_of(DAY_TICKS) {
        for resident in residents {
            resident.routine.spoil();
        }
    }
}

impl Simulation {
    pub fn new(bundle: &WorldBundle, actors: usize) -> Result<Self, &'static str> {
        if !bundle.verify() {
            return Err("Invalid region or population");
        }
        Self::build(bundle, actors, || NavBake::bake(bundle))
    }

    /// [`Simulation::new`] without hashing a region that was already checked.
    pub(crate) fn from_verified(
        bundle: &VerifiedBundle,
        actors: usize,
    ) -> Result<Self, &'static str> {
        Self::build(bundle, actors, || NavBake::bake_verified(bundle))
    }

    fn build(
        bundle: &WorldBundle,
        actors: usize,
        bake: impl FnOnce() -> Result<NavBake, &'static str>,
    ) -> Result<Self, &'static str> {
        if actors > MAX_ACTORS {
            return Err("Invalid region or population");
        }
        let terrain = Terrain::new(&bundle.region)?;
        let settlement = &bundle.region.settlement;
        let seed = bundle.region.id.seed;
        let clock = WorldClock::at(seed, 0);
        let plaza = settlement
            .plaza
            .as_ref()
            .map_or(settlement.centre, |paving| paving.centre);
        // Steering and whereabouts add offsets to the plaza and to lot bases.
        if !terrain.contains(plaza) {
            return Err("Plaza outside terrain");
        }
        let (obstacles, width) = (&terrain.obstacles, terrain.width_mm);
        let [x, z] = spawn_place(&bundle.region, &terrain);
        let spawn = terrain.spawn(PositionMm([x, 0, z]))?;
        let mut lots = HashMap::<LotId, usize>::new();
        for (index, building) in settlement.buildings.iter().enumerate() {
            if lots.insert(building.id, index).is_some() {
                return Err("Duplicate lot");
            }
        }
        let mut slots = HashMap::new();
        let mut residents = Vec::new();
        let mut places = Vec::new();
        for building in &settlement.buildings {
            let profile = building.resident.clone();
            if slots.insert(profile.id, residents.len()).is_some() {
                return Err("Duplicate resident");
            }
            let (Some(&home), Some(&workplace)) =
                (lots.get(&profile.home), lots.get(&profile.workplace))
            else {
                return Err("Resident home or workplace is not a settlement lot");
            };
            let (home, workplace) = (obstacles.0[home], obstacles.0[workplace]);
            let beside = |[x, z]: [i32; 2]| standing_place(obstacles, width, [x, z]);
            let [hx, hz] = home.centre;
            let [wx, wz] = workplace.centre;
            let door = beside([hx, hz + home.half[1] + CLEARANCE_MM]);
            let bench = beside([wx + workplace.half[0] + BENCH_GAP_MM, wz]);
            let plot = beside([hx, hz + home.half[1] + PLOT_GAP_MM]);
            let ring = PLAZA_RING_MM[residents.len() % PLAZA_RING_MM.len()];
            let lookouts = [
                [-EXPLORE_MM, 0],
                [0, -EXPLORE_MM],
                [EXPLORE_MM, 0],
                [0, EXPLORE_MM],
            ];
            let spots = Places {
                door,
                bench,
                plot,
                errands: Errands {
                    work: beside(bench),
                    gather: beside(plot),
                    rest: beside(door),
                    socialize: beside(offset(plaza, ring)),
                    explore: lookouts.map(|[dx, dz]| beside([door[0] + dx, door[1] + dz])),
                },
                trade: match workplace.kind {
                    BuildingKind::Forge => Skill::Smithing,
                    BuildingKind::Cottage => Skill::Pottery,
                },
            };
            let mut routine = Routine::default();
            routine.decide(&profile, Some(profile.secondary_trait), &clock, 0, false);
            residents.push(Resident {
                body: terrain.spawn(PositionMm([spots.door[0], 0, spots.door[1]]))?,
                home: settlement.buildings[lots[&profile.home]].base,
                workplace: settlement.buildings[lots[&profile.workplace]].base,
                skills: Skills::default(),
                profile,
                routine,
            });
            places.push(spots);
        }
        // Nobody to route in the wilderness. A grid the bake does not support
        // leaves its residents on the corner detours.
        let bake = (!residents.is_empty()).then(bake).and_then(Result::ok);
        Ok(Self {
            terrain,
            navigator: Navigator::new(bake),
            routes: residents.iter().map(|_| RouteMemo::default()).collect(),
            region: bundle.region.id,
            plaza,
            places,
            materials: materials(&bundle.region),
            shore: Shore::new(&bundle.region),
            side: i32::from(bundle.region.side),
            spacing_mm: bundle.region.spacing_mm as i32,
            slots,
            trail: Trail::default(),
            crowd: Crowd::default(),
            spawn,
            encoded: Fragments::new(residents.len()),
            state: State {
                schema: CHECKPOINT_SCHEMA,
                region_hash: bundle.blake3.clone(),
                tick: 0,
                clock,
                actors: vec![spawn; actors],
                crafters: vec![Crafter::default(); actors],
                residents,
                events: LocalEvents::default(),
                market: Market::default(),
                npc_memories: ResidentMemoryBank::default(),
                order_book: OrderBook::default(),
            },
        })
    }

    pub fn tick(&self) -> u64 {
        self.state.tick
    }
    /// The tick a successful frame would commit. Rejections use the same tick.
    pub fn next_tick(&self) -> Result<u64, &'static str> {
        self.tick()
            .checked_add(1)
            .ok_or("Simulation clock exhausted")
    }
    /// Day, time of day and weather at the current tick.
    pub fn clock(&self) -> WorldClock {
        self.state.clock
    }
    /// Where residents gather: the settlement plaza, or its centre without one.
    pub fn plaza(&self) -> PositionMm {
        self.plaza
    }
    /// Atomic movement checkpoint for the owning client, including jump velocity.
    pub fn actor_body(&self, slot: usize) -> Option<Body> {
        self.state.actors.get(slot).copied()
    }
    pub fn actor(&self, slot: usize) -> Option<PositionMm> {
        self.state.actors.get(slot).map(|b| b.position)
    }
    pub(crate) fn actor_count(&self) -> usize {
        self.state.actors.len()
    }
    pub(crate) fn region_hash(&self) -> &str {
        &self.state.region_hash
    }
    pub fn residents(&self) -> &[Resident] {
        &self.state.residents
    }
    /// The settlement event in force. It arises from the weather and the
    /// residents' own state.
    pub fn local_event(&self) -> Option<LocalEvent> {
        self.state.events.active()
    }
    /// Supplies the settlement still wants. Zero without a shortage.
    pub fn shortage(&self) -> u16 {
        self.state.events.shortage()
    }
    pub fn slot(&self, id: NpcId) -> Option<usize> {
        self.slots.get(&id).copied()
    }
    /// Remaining accelerated tasks for this actor.
    pub fn boosts(&self, slot: usize) -> Option<crate::Boosts> {
        self.state.crafters.get(slot).map(Crafter::boosts)
    }
    /// This actor's stamina and the wait before it returns.
    pub fn stamina(&self, slot: usize) -> Option<crate::Stamina> {
        self.state.crafters.get(slot).map(Crafter::stamina)
    }
    /// The dodge this actor is in, including its recovery.
    pub fn dodge(&self, slot: usize) -> Option<crate::Dodge> {
        self.state.crafters.get(slot).and_then(Crafter::dodge)
    }

    pub fn commission(&self, slot: usize) -> Option<crate::Commission> {
        let r = self.state.residents.get(slot)?;
        r.routine.commission(
            r.profile.background,
            self.state.clock.day,
            self.local_event(),
        )
    }

    /// Where new actors start: open ground at the settlement centre, or the
    /// nearest dry ground if that is flooded. Also the fallback exchange point
    /// in regions with no workshops.
    pub fn stall(&self) -> PositionMm {
        self.spawn.position
    }

    /// Oldest first. Use ListingId::of to select a piece across ticks.
    pub fn market(&self) -> &[Item] {
        self.state.market.items()
    }

    /// Bounded episodic memory rings and spatial gossip state for this region.
    pub fn npc_memories(&self) -> &ResidentMemoryBank {
        &self.state.npc_memories
    }

    /// Authoritative fixed-tick limit-order market board for this region.
    pub fn order_book(&self) -> &OrderBook {
        &self.state.order_book
    }

    fn validate_memory_subject(&self, subject: MemorySubject) -> Result<(), &'static str> {
        match subject {
            MemorySubject::Actor(slot) if slot < self.state.actors.len() => Ok(()),
            MemorySubject::Resident(slot) if slot < self.state.residents.len() => Ok(()),
            _ => Err("Unknown memory subject"),
        }
    }

    fn validate_market_participant(
        &self,
        participant: MarketParticipant,
    ) -> Result<(), &'static str> {
        match participant {
            MarketParticipant::Actor(slot) if slot < self.state.actors.len() => Ok(()),
            MarketParticipant::Resident(slot) if slot < self.state.residents.len() => Ok(()),
            _ => Err("Unknown market participant"),
        }
    }

    /// Record a firsthand episodic memory for `resident_slot` at the current simulation tick.
    ///
    /// Headless library/test entry point: not yet wired through [`RegionIntent`], desktop
    /// UI, or zone network replication.
    pub fn record_npc_memory(
        &mut self,
        resident_slot: usize,
        subject: MemorySubject,
        event: MemoryEvent,
        sentiment_delta: i32,
    ) -> Result<bool, &'static str> {
        if resident_slot >= self.state.residents.len() {
            return Err("Unknown resident");
        }
        self.validate_memory_subject(subject)?;
        if !event.valid_for_world(self.state.actors.len()) {
            return Err("Invalid episodic memory event");
        }
        self.encoded.npc_memories.clear();
        self.state.npc_memories.record_firsthand(
            resident_slot,
            self.state.tick,
            subject,
            event,
            sentiment_delta,
        )
    }

    /// Run one deterministic resident-to-resident spatial gossip pass at the current tick.
    ///
    /// Headless library/test entry point (also triggered automatically by
    /// [`Simulation::step`] every [`GOSSIP_INTERVAL_TICKS`] when `npc_memories` is non-empty).
    pub fn propagate_npc_gossip(&mut self, hearing_radius_mm: i64) -> usize {
        self.encoded.npc_memories.clear();
        let State {
            tick,
            residents,
            npc_memories,
            ..
        } = &mut self.state;
        npc_memories.propagate_gossip_with(
            residents.len(),
            |slot| residents[slot].body.position,
            *tick,
            hearing_radius_mm,
        )
    }

    /// Configure the region order book's fee sink (basis points) and optional per-resident cap.
    ///
    /// Headless library/test entry point: lowering `resident_inventory_cap` below a
    /// resident's existing holdings never seizes or drops items; it only blocks new
    /// resident deposits and new resident buy orders until holdings fall below the cap.
    pub fn configure_order_book(&mut self, config: MarketConfig) -> Result<(), &'static str> {
        self.encoded.order_book.clear();
        self.state.order_book.set_config(config)
    }

    /// Credit integer coin units to a participant's order-book account.
    ///
    /// Headless library/test entry point: not yet wired through [`RegionIntent`],
    /// currency faucets, or zone network replication.
    pub fn deposit_market_coins(
        &mut self,
        participant: MarketParticipant,
        coins: u64,
    ) -> Result<(), &'static str> {
        self.validate_market_participant(participant)?;
        self.encoded.order_book.clear();
        self.state.order_book.deposit_coins(participant, coins)
    }

    /// Deposit an item into a participant's order-book account.
    ///
    /// Headless library/test entry point: does not pull from or mutate a player's
    /// [`Crafter`] inventory yet, and is not yet wired through [`RegionIntent`] or
    /// zone network replication.
    pub fn deposit_market_item(
        &mut self,
        participant: MarketParticipant,
        item: Item,
    ) -> Result<(), &'static str> {
        self.validate_market_participant(participant)?;
        if !item.valid(self.state.actors.len(), self.state.tick)
            || !self.off_market(item, &self.state)
        {
            return Err("Invalid market item");
        }
        if let Some(id) = ListingId::of(item)
            && (self
                .state
                .crafters
                .iter()
                .flat_map(|c| c.inventory().items())
                .copied()
                .chain(self.state.order_book.all_items())
                .any(|existing| ListingId::of(existing) == Some(id)))
        {
            return Err("Duplicate resident item");
        }
        self.encoded.order_book.clear();
        self.state.order_book.deposit_item(participant, item)
    }

    /// Execute an authoritative limit-order command at the current simulation tick.
    /// Any fill involving a resident also records a [`MemoryEvent::MarketTrade`] memory.
    ///
    /// Headless library/test entry point: trades settle inside the region [`OrderBook`]
    /// accounts and are not yet wired through [`RegionIntent`], [`Crafter`] inventories,
    /// desktop UI, or zone network replication.
    pub fn submit_order_book_command(
        &mut self,
        command: &OrderCommand,
    ) -> Result<OrderOutcome, &'static str> {
        let owner = match command {
            OrderCommand::PlaceBuy { owner, .. }
            | OrderCommand::PlaceSell { owner, .. }
            | OrderCommand::Cancel { owner, .. } => *owner,
        };
        self.validate_market_participant(owner)?;
        let tick = self.state.tick;
        // A fill may also leave its resident a memory.
        self.encoded.order_book.clear();
        self.encoded.npc_memories.clear();
        let outcome = self.state.order_book.execute(command, tick)?;
        if let OrderOutcome::Placed(ref receipt) = outcome {
            let as_subject = |who: MarketParticipant| match who {
                MarketParticipant::Actor(slot) => MemorySubject::Actor(slot),
                MarketParticipant::Resident(slot) => MemorySubject::Resident(slot),
            };
            for fill in &receipt.fills {
                let event = MemoryEvent::MarketTrade {
                    item_kind: fill.item_kind,
                    price_coins: fill.price_coins,
                    quantity: 1,
                };
                let sentiment = event.default_sentiment();
                if let MarketParticipant::Resident(slot) = fill.seller {
                    let _ = self.state.npc_memories.record_firsthand(
                        slot,
                        fill.tick,
                        as_subject(fill.buyer),
                        event,
                        sentiment,
                    );
                }
                if let MarketParticipant::Resident(slot) = fill.buyer {
                    let _ = self.state.npc_memories.record_firsthand(
                        slot,
                        fill.tick,
                        as_subject(fill.seller),
                        event,
                        sentiment,
                    );
                }
            }
        }
        Ok(outcome)
    }

    pub fn inventory(&self, slot: usize) -> Option<&Inventory> {
        self.state.crafters.get(slot).map(Crafter::inventory)
    }
    /// What this actor has practised.
    pub fn skills(&self, slot: usize) -> Option<&Skills> {
        self.state.crafters.get(slot).map(Crafter::skills)
    }
    /// The task this actor is holding and the ticks spent on it so far.
    pub fn task(&self, slot: usize) -> Option<(Task, u16)> {
        self.state.crafters.get(slot).and_then(Crafter::task)
    }
    /// Ticks this actor needs to finish `task` without interruption.
    pub fn task_ticks(&self, slot: usize, task: Task) -> Option<u16> {
        self.state.crafters.get(slot).map(|c| c.duration(task))
    }
    /// The raw material `RegionIntent::Gather` yields at `at`.
    pub fn material(&self, at: PositionMm) -> ItemKind {
        material_at(&self.materials, self.side, self.spacing_mm, at)
    }
    /// The doorstep a resident rests, shelters and spawns at, and the bench
    /// outside the workplace. Both are clear of every building.
    pub fn doorstep(&self, slot: usize) -> Option<[i32; 2]> {
        self.places.get(slot).map(|places| places.door)
    }
    pub fn bench(&self, slot: usize) -> Option<[i32; 2]> {
        self.places.get(slot).map(|places| places.bench)
    }
    /// The resident's gathering destination in local X/Z millimetres.
    pub fn plot(&self, slot: usize) -> Option<[i32; 2]> {
        self.places.get(slot).map(|places| places.plot)
    }
    pub fn whereabouts(&self, slot: usize) -> Option<Whereabouts> {
        let resident = self.state.residents.get(slot)?;
        let places = &self.places[slot];
        let at = resident.position();
        Some(if within(at, places.door, AT_LOT_MM) {
            Whereabouts::Home
        } else if within(at, places.bench, AT_LOT_MM) {
            Whereabouts::Workplace
        } else if within(at, xz(self.plaza), AT_PLAZA_MM) {
            Whereabouts::Plaza
        } else {
            Whereabouts::Outdoors
        })
    }
    pub fn digest(&self) -> serde_json::Result<String> {
        digest(&self.state)
    }

    fn reach(&self, actor: &Body, id: NpcId) -> Result<(), &'static str> {
        let slot = *self.slots.get(&id).ok_or("Unknown resident")?;
        let target = self.state.residents[slot].position();
        Self::check_distance(actor, target)?;
        // Greeting, helping and giving need a clear view, not only distance.
        if !self.terrain.sight_line_clear(actor.position, target) {
            return Err("Out of sight");
        }
        Ok(())
    }

    fn check_distance(actor: &Body, target: PositionMm) -> Result<(), &'static str> {
        let distance_sq = actor
            .position
            .0
            .into_iter()
            .zip(target.0)
            .map(|(a, b)| (i64::from(a) - i64::from(b)).pow(2))
            .sum::<i64>();
        if distance_sq > INTERACTION_REACH_MM.pow(2) {
            return Err("Outside interaction range");
        }
        Ok(())
    }

    /// Where a target's capsule centre is. `None` for an unknown slot.
    pub fn target_position(&self, target: Target) -> Option<PositionMm> {
        match target {
            Target::Actor(slot) => self.actor(slot),
            Target::Resident(slot) => self.state.residents.get(slot).map(Resident::position),
        }
    }

    /// Whether the straight line between two points crosses no terrain,
    /// region wall or building. Use capsule centres for actors and residents.
    pub fn has_line_of_sight(&self, from: PositionMm, to: PositionMm) -> bool {
        self.terrain.sight_line_clear(from, to)
    }

    /// Every actor and resident capsule the swing touches from `origin` and
    /// can be seen from it, nearest first. Actors in a dodge's invulnerable
    /// window are left out. Read-only and repeatable: the result depends only
    /// on saved state and the region bundle. Actor slots parked by an [`crate::Atlas`] are included; use
    /// [`crate::Atlas::query_actors_in_arc`] to skip them.
    pub fn query_actors_in_arc(
        &self,
        origin: PositionMm,
        swing: &Swing,
        exclude: Option<Target>,
    ) -> Result<Vec<Hit>, &'static str> {
        swing.validate()?;
        let crafters = &self.state.crafters;
        let actors = (self.state.actors.iter().enumerate())
            .filter(|&(slot, _)| !crafters[slot].invulnerable())
            .map(|(slot, body)| (Target::Actor(slot), body.position));
        let residents = (self.state.residents.iter().enumerate())
            .map(|(slot, resident)| (Target::Resident(slot), resident.position()));
        let mut hits: Vec<Hit> = actors
            .chain(residents)
            .filter(|&(target, at)| {
                Some(target) != exclude
                    && swing.touches(origin, at)
                    && self.terrain.sight_line_clear(origin, at)
            })
            .map(|(target, at)| Hit {
                target,
                distance_mm: hitbox::distance_mm(origin, at),
            })
            .collect();
        hitbox::sort(&mut hits);
        Ok(hits)
    }

    /// A local checkpoint. The original verified region supplies the static collision scene.
    pub fn save(&self) -> serde_json::Result<Vec<u8>> {
        seal(&self.state, 0).map(|(_, bytes)| bytes)
    }

    pub fn restore(bundle: &WorldBundle, bytes: &[u8]) -> Result<Self, &'static str> {
        let (hash, state): (String, State) =
            serde_json::from_slice(bytes).map_err(|_| "Invalid checkpoint")?;
        if state.schema != CHECKPOINT_SCHEMA {
            return Err("Unsupported checkpoint schema");
        }
        if state.region_hash != bundle.blake3 || digest(&state).ok() != Some(hash) {
            return Err("Checkpoint digest mismatch");
        }
        Self::new(bundle, state.actors.len())?.adopt(state)
    }

    /// A local stamp must match a real workshop and its saved production.
    /// Travelling items retain their original lot without loading remote terrain.
    fn authentic(&self, item: Item, residents: &[Resident]) -> bool {
        let Some(id) = ListingId::of(item) else {
            return true;
        };
        if id.maker.region != self.region {
            return id.maker.region.seed == self.region.seed;
        }
        let Some(slot) = self.slot(NpcId::Resident(id.maker)) else {
            return false;
        };
        let trade = self.places[slot].trade;
        let maker = &residents[slot];
        let stamp = item.provenance.expect("resident listing");
        item.kind
            .recipe()
            .is_some_and(|recipe| recipe.skill == trade)
            && maker.routine.goods_made >= u32::from(stamp.streak)
            && maker.skills.level(trade) >= stamp.skill_level
    }

    fn valid_memories(&self, resident: &Resident, state: &State) -> bool {
        let routine = &resident.routine;
        let heard = routine.heard.iter().map(|news| &news.episode);
        routine.episodes.iter().chain(heard).all(|episode| {
            let item = match episode.event {
                Event::SoldAtMarket { item, .. } => {
                    let Some(id) = ListingId::of(item) else {
                        return false;
                    };
                    if NpcId::Resident(id.maker) != resident.profile.id {
                        return false;
                    }
                    item
                }
                Event::ReceivedGift { item, .. } | Event::FilledCommission { item, .. } => item,
                _ => return true,
            };
            self.off_market(item, state)
        })
    }

    fn off_market(&self, item: Item, state: &State) -> bool {
        self.authentic(item, &state.residents)
            && ListingId::of(item).is_none_or(|id| state.market.position(id).is_none())
    }

    fn valid_crafter(&self, crafter: &Crafter, state: &State) -> bool {
        crafter.valid(state.actors.len(), state.tick)
            && crafter
                .inventory()
                .items()
                .iter()
                .all(|&item| self.off_market(item, state))
    }

    /// Replace a fresh simulation's state with a saved one that fits it. Stores
    /// saved before [`MAX_RESIDENT_SUPPLIES`] existed are cut down to it.
    fn adopt(mut self, mut state: State) -> Result<Self, &'static str> {
        let sim = &mut self;
        let (actors, population) = (state.actors.len(), state.residents.len());
        let second = state.tick / u64::from(TICKS_PER_SECOND);
        if state.clock != WorldClock::at(sim.region.seed, state.tick)
            || !state.events.valid(&state.clock, second)
            || population != sim.slots.len()
            || !state.market.valid(state.tick, |item| {
                ListingId::of(item).is_some_and(|id| id.maker.region == sim.region)
                    && sim.authentic(item, &state.residents)
            })
            || state.crafters.len() != actors
            || !crate::market::unique_ownership(
                &state.crafters,
                [&state.market],
                [&state.order_book],
            )
            || !state
                .npc_memories
                .valid_for_world(actors, population, state.tick)
            || !state
                .order_book
                .valid_for_world(actors, population, state.tick)
            || state
                .order_book
                .all_items()
                .any(|item| !sim.off_market(item, &state))
            || state
                .crafters
                .iter()
                .any(|crafter| !sim.valid_crafter(crafter, &state))
            || state
                .residents
                .iter()
                .zip(&sim.state.residents)
                .enumerate()
                .any(|(slot, (saved, initial))| {
                    saved.profile != initial.profile
                        || saved.home != initial.home
                        || saved.workplace != initial.workplace
                        || saved.routine.neighbours.contains_key(&slot)
                        // Nobody hears their own story, or anything from themselves.
                        || saved
                            .routine
                            .heard
                            .iter()
                            .any(|heard| heard.teller == slot || heard.witness == slot)
                        || !saved
                            .routine
                            .valid(actors, population, state.tick, state.clock.day)
                        || !sim.valid_memories(saved, &state)
                        || !saved.skills.valid()
                        || !sim.terrain.valid(saved.body)
                })
            || state.actors.iter().any(|&body| !sim.terrain.valid(body))
        {
            return Err("Invalid checkpoint population");
        }
        for resident in &mut state.residents {
            resident.routine.clamp_supplies();
        }
        sim.encoded = Fragments::new(population);
        sim.state = state;
        Ok(self)
    }

    pub(crate) fn width_mm(&self) -> i32 {
        self.terrain.width_mm
    }

    /// What the seed cannot regenerate. Actors are saved by the atlas.
    pub(crate) fn delta(&self) -> RegionDelta<'_> {
        let residents = self.state.residents.iter().map(|resident| ResidentDelta {
            routine: Cow::Borrowed(&resident.routine),
            skills: resident.skills,
            body: resident.body,
        });
        RegionDelta {
            region_hash: Cow::Borrowed(&self.state.region_hash),
            tick: self.state.tick,
            residents: residents.collect(),
            events: Cow::Borrowed(&self.state.events),
            market: Cow::Borrowed(&self.state.market),
            npc_memories: (!self.state.npc_memories.is_empty())
                .then_some(RefOrBox::Borrowed(&self.state.npc_memories)),
            order_book: (!self.state.order_book.is_empty())
                .then_some(RefOrBox::Borrowed(&self.state.order_book)),
        }
    }

    /// [`Self::delta`] with the JSON of whatever has not changed since last time.
    pub(crate) fn encoded_delta(&self) -> serde_json::Result<EncodedDelta<'_>> {
        let (state, encoded) = (&self.state, &self.encoded);
        let residents = state.residents.iter().zip(&encoded.routines);
        let residents = residents.map(|(resident, routine)| {
            Ok(EncodedResident {
                routine: routine.get(&resident.routine)?,
                skills: &resident.skills,
                body: &resident.body,
            })
        });
        Ok(EncodedDelta {
            region_hash: &state.region_hash,
            tick: state.tick,
            residents: residents.collect::<serde_json::Result<_>>()?,
            events: encoded.events.get(&state.events)?,
            market: (!state.market.is_empty())
                .then(|| encoded.market.get(&state.market))
                .transpose()?,
            npc_memories: (!state.npc_memories.is_empty())
                .then(|| encoded.npc_memories.get(&state.npc_memories))
                .transpose()?,
            order_book: (!state.order_book.is_empty())
                .then(|| encoded.order_book.get(&state.order_book))
                .transpose()?,
        })
    }

    /// Rebuild a region from its regenerated bundle and saved delta, with every
    /// actor parked. Rejects whatever `restore` would reject.
    pub(crate) fn rebuild(
        bundle: &VerifiedBundle,
        actors: usize,
        delta: RegionDelta<'_>,
    ) -> Result<Self, &'static str> {
        let sim = Self::from_verified(bundle, actors)?;
        // A changed generator must not put saved residents on different ground.
        if delta.region_hash != bundle.blake3 {
            return Err("Region differs from the one saved");
        }
        if delta.residents.len() != sim.state.residents.len() {
            return Err("Invalid checkpoint population");
        }
        let residents = sim.state.residents.iter().zip(delta.residents);
        let residents = residents.map(|(initial, saved)| Resident {
            routine: saved.routine.into_owned(),
            skills: saved.skills,
            body: saved.body,
            profile: initial.profile.clone(),
            home: initial.home,
            workplace: initial.workplace,
        });
        let state = State {
            schema: CHECKPOINT_SCHEMA,
            region_hash: delta.region_hash.into_owned(),
            tick: delta.tick,
            clock: WorldClock::at(sim.region.seed, delta.tick),
            actors: sim.state.actors.clone(),
            crafters: sim.state.crafters.clone(),
            residents: residents.collect(),
            events: delta.events.into_owned(),
            market: delta.market.into_owned(),
            npc_memories: delta
                .npc_memories
                .map(RefOrBox::into_owned)
                .unwrap_or_default(),
            order_book: delta
                .order_book
                .map(RefOrBox::into_owned)
                .unwrap_or_default(),
        };
        sim.adopt(state)
    }

    /// The body an actor arriving at `[x, z]` would have: grounded on the
    /// surface there and clear of every building.
    pub(crate) fn entry(&self, [x, z]: [i32; 2]) -> Result<Body, &'static str> {
        let body = self.terrain.spawn(PositionMm([x, 0, z]))?;
        if !self.terrain.valid(body) {
            return Err("No room to arrive there");
        }
        Ok(body)
    }

    /// Where an actor crossing a border to `at` comes to stand. Dry ground
    /// clear of buildings is taken as it is. From under water, inside a wall
    /// or on a roof they move to the nearest ground that is dry and open,
    /// `margin_mm` or more from the edges. A region without any keeps `at`,
    /// so a lake that fills a region can still be crossed.
    pub(crate) fn arrival(&self, at: [i32; 2], margin_mm: i32) -> Result<Body, &'static str> {
        let obstacles = &self.terrain.obstacles;
        if !self.shore.submerged(at) && obstacles.open(at, EMBEDDED_MM) {
            return self.entry(at);
        }
        self.shore
            .dry_near(at, margin_mm)
            .filter(|&dry| obstacles.open(dry, i64::from(CLEARANCE_MM)))
            .find_map(|dry| self.entry(dry).ok())
            .map_or_else(|| self.entry(at), Ok)
    }

    /// Stand an arriving actor in this region with what they carry and know.
    /// `body` comes from [`Self::arrival`] or a save.
    pub(crate) fn admit(
        &mut self,
        slot: usize,
        body: Body,
        crafter: Crafter,
    ) -> Result<(), &'static str> {
        let actors = self.state.actors.len();
        if slot >= actors || !self.terrain.valid(body) || !self.valid_crafter(&crafter, &self.state)
        {
            return Err("Invalid actor");
        }
        self.state.actors[slot] = body;
        self.state.crafters[slot] = crafter;
        Ok(())
    }

    /// Take an actor out of this region. Their slot parks at the spawn with
    /// nothing in hand, and no resident keeps waiting on them.
    pub(crate) fn depart(&mut self, slot: usize) -> (Body, Crafter) {
        let body = std::mem::replace(&mut self.state.actors[slot], self.spawn);
        let crafter = std::mem::take(&mut self.state.crafters[slot]);
        let residents = self.state.residents.iter_mut();
        for (resident, encoded) in residents.zip(&mut self.encoded.routines) {
            if resident.routine.responding_to == Some(slot) {
                resident.routine.responding_to = None;
                encoded.clear();
            }
        }
        (body, crafter)
    }

    /// The saved body and crafter of an actor standing here.
    pub(crate) fn occupant(&self, slot: usize) -> (Body, &Crafter) {
        (self.state.actors[slot], &self.state.crafters[slot])
    }

    /// Catch an empty region up to `to` without physics. The clock, weather and
    /// settlement events advance exactly as in `step`. Residents decide once per
    /// elapsed second as if each had reached where it was going, and plaza
    /// company, bonds and hearsay follow from those decisions. Walking is not
    /// simulated: afterwards a resident stands at their destination when the
    /// elapsed time covers the walk, and otherwise where they were.
    pub(crate) fn fast_forward(&mut self, to: u64) {
        let rate = u64::from(TICKS_PER_SECOND);
        let State {
            tick,
            clock,
            actors,
            residents,
            events,
            market,
            ..
        } = &mut self.state;
        let elapsed = to.saturating_sub(*tick);
        if elapsed == 0 {
            return;
        }
        self.encoded.clear_second();
        let Crowd { gathered, told } = &mut self.crowd;
        for second in *tick / rate + 1..=to / rate {
            let next = second * rate;
            *clock = WorldClock::at(self.region.seed, next);
            let goodwill = residents.iter().map(|r| r.routine.goodwill()).sum();
            events.advance(clock, second, goodwill, residents.len());
            let local = events.active();
            gathered.clear();
            for slot in 0..residents.len() {
                let room = stall_turn(residents, &self.places, slot, next, market);
                if decide(
                    &mut residents[slot],
                    self.places[slot].trade,
                    true,
                    DecisionTime {
                        local,
                        clock,
                        tick: next,
                    },
                    events,
                    &mut NpcDecisionSource::Authored,
                    market,
                    room,
                ) {
                    gathered.push(slot);
                }
            }
            converse(residents, gathered, told, next, clock);
            spoil_at_midnight(residents, next);
        }
        let scene = Scene {
            actors,
            obstacles: &self.terrain.obstacles,
            navigator: &self.navigator,
            width: self.terrain.width_mm,
            stride_mm: 0,
        };
        let reach_mm = (u128::from(elapsed) * u128::from(WALK_MM_PER_SECOND) / u128::from(rate))
            .min(i64::MAX as u128) as i64;
        for (resident, places) in residents.iter_mut().zip(&self.places) {
            let [x, z] = resident.destination(places, &scene);
            if within(resident.body.position, [x, z], reach_mm)
                && let Ok(body) = self.terrain.spawn(PositionMm([x, 0, z]))
            {
                resident.body = body;
            }
        }
        *tick = to;
    }

    /// Whether `step` would accept this intent from this actor slot at the
    /// current tick. `step` applies the same rule to every slot, so a caller
    /// with several independent submitters can drop one bad intent instead of
    /// losing the frame.
    pub fn check(&self, slot: usize, intent: RegionIntent) -> Result<(), &'static str> {
        use RegionIntent::*;
        let (Some(actor), Some(crafter)) =
            (self.state.actors.get(slot), self.state.crafters.get(slot))
        else {
            return Err("Unknown actor");
        };
        if crafter.dodge().is_some() && !matches!(intent, Move(_)) {
            return Err("Still dodging");
        }
        match intent {
            Expedition { .. } => return Err("Expedition requires an atlas"),
            Move(delta) => validate_move(delta, MM_PER_TICK)?,
            Help(id) | Greet(id) => self.reach(actor, id)?,
            Gather if crafter.inventory().is_full() => return Err("Inventory full"),
            Gather => {}
            Craft(kind) => {
                let recipe = kind.recipe().ok_or("Not a craftable item")?;
                let obstacles = &self.terrain.obstacles;
                if !obstacles.near(recipe.station, actor.position, STATION_REACH_MM) {
                    return Err("No workshop for that within reach");
                }
                if !crafter.inventory().can_craft(kind) {
                    return Err("Missing materials");
                }
            }
            UseItem(slot) => crafter.check_use(slot)?,
            Barter { payment, wanted } => {
                Self::check_distance(actor, self.stall())?;
                crafter.check_barter(payment, wanted)?;
            }
            Buy { payment, listing } => {
                Self::check_distance(actor, self.stall())?;
                crafter.check_payment(&payment)?;
                if self.state.market.position(listing).is_none() {
                    return Err("Unknown market listing");
                }
            }
            Gift(id, slot) => {
                self.reach(actor, id)?;
                if slot >= crafter.inventory().items().len() {
                    return Err("No item in that slot");
                }
            }
            Dodge(_) if !actor.grounded() => return Err("Dodge needs footing"),
            Dodge(direction) => crafter.check_dodge(direction)?,
        }
        Ok(())
    }

    /// One 60 Hz frame. Missing trailing slots idle. Validate the entire input
    /// against pre-tick positions before mutating anything, including memories.
    pub fn step(&mut self, inputs: &[RegionIntent]) -> Result<(), &'static str> {
        self.step_with_decisions(inputs, NpcDecisionSource::Authored)
    }

    /// Offline harness for the same frame. Rejected frames consume no decisions.
    /// With [`NpcDecisionSource::Recorded`], replay depends on the external
    /// decision log as well as the player journal. Keep both to reproduce the run.
    /// An unsupported recording version rejects the frame before any mutation.
    pub fn step_with_decisions(
        &mut self,
        inputs: &[RegionIntent],
        mut source: NpcDecisionSource<'_>,
    ) -> Result<(), &'static str> {
        use RegionIntent::*;
        source.validate()?;
        let next = self.next_tick()?;
        if inputs.len() > self.state.actors.len() {
            return Err("Unknown actor");
        }
        for (slot, input) in inputs.iter().enumerate() {
            self.check(slot, *input)?;
        }
        let State {
            tick,
            clock,
            actors,
            crafters,
            residents,
            events,
            market,
            npc_memories,
            ..
        } = &mut self.state;
        for (i, (actor, crafter)) in actors.iter_mut().zip(crafters.iter_mut()).enumerate() {
            let input = inputs.get(i).copied();
            match input {
                Some(Gather) => {
                    // Raw materials come from the ground the actor stood on before this tick.
                    let ground =
                        material_at(&self.materials, self.side, self.spacing_mm, actor.position);
                    crafter.work(Task::Gather, i, *tick, ground);
                }
                Some(Craft(kind)) => crafter.work(Task::Craft(kind), i, *tick, kind),
                Some(Barter { payment, wanted }) => {
                    crafter.work(Task::Barter { payment, wanted }, i, *tick, wanted)
                }
                _ => crafter.rest(),
            }
            let start = match input {
                Some(Dodge(direction)) => Some(direction),
                _ => None,
            };
            let burst = crafter.exert(start);
            let delta = match input {
                Some(Move(delta)) => burst.unwrap_or(delta),
                // A burst runs on when its actor sends nothing.
                Some(Dodge(_)) | None => burst.unwrap_or_default(),
                Some(action @ (Help(id) | Greet(id))) => {
                    let slot = self.slots[&id];
                    self.encoded.routines[slot].clear();
                    residents[slot]
                        .routine
                        .meet(i, matches!(action, Help(_)), *tick, clock);
                    [0; 3]
                }
                Some(Buy { payment, listing }) => {
                    // Slot order resolves simultaneous claims. A later buyer
                    // keeps their payment and never gets a different piece.
                    if let Some(item) = market.take(listing) {
                        let paid = crafter.pay(payment, item);
                        let seller = self.slots[&NpcId::Resident(listing.maker)];
                        self.encoded.market.clear();
                        self.encoded.routines[seller].clear();
                        residents[seller].routine.sell(i, item, paid, clock);
                    }
                    [0; 3]
                }
                Some(UseItem(slot)) => {
                    crafter.consume(slot);
                    [0; 3]
                }
                Some(Gift(id, slot)) => {
                    if let Some(item) = crafter.give(slot) {
                        let slot = self.slots[&id];
                        self.encoded.routines[slot].clear();
                        let resident = &mut residents[slot];
                        let routine = &mut resident.routine;
                        let local = events.active();
                        // Slot order breaks ties. A second delivery is still a gift.
                        let order =
                            routine.commission(resident.profile.background, clock.day, local);
                        routine.receive(i, item, *tick, clock, local);
                        if order.is_some_and(|request| request.accepts(item)) {
                            routine.fill(i, item, clock);
                            crafter.commission_xp(item.kind);
                        }
                        if local == Some(LocalEvent::SupplyShortage) {
                            self.encoded.events.clear();
                            events.relieve(SHORTAGE_GIFT_RELIEF);
                        }
                    }
                    [0; 3]
                }
                Some(Gather | Craft(_) | Barter { .. } | Expedition { .. }) => [0; 3],
            };
            let from = actor.position;
            self.terrain.walk(actor, delta);
            if delta != [0; 3] {
                crafter.travel(from, actor.position);
            }
        }
        let deciding = next.is_multiple_of(u64::from(TICKS_PER_SECOND));
        let scene = Scene {
            actors,
            obstacles: &self.terrain.obstacles,
            navigator: &self.navigator,
            width: self.terrain.width_mm,
            stride_mm: stride_mm(next),
        };
        if deciding {
            self.encoded.clear_second();
            *clock = WorldClock::at(self.region.seed, next);
            let goodwill = residents.iter().map(|r| r.routine.goodwill()).sum();
            let second = next / u64::from(TICKS_PER_SECOND);
            events.advance(clock, second, goodwill, residents.len());
        }
        // Every resident decides this second under the same event.
        let local = events.active();
        // Residents who spent the last second standing together at the plaza.
        let Crowd { gathered, told } = &mut self.crowd;
        gathered.clear();
        let errands = self.places.iter().zip(&mut self.routes);
        for (slot, (places, memo)) in errands.enumerate() {
            let room = deciding && stall_turn(residents, &self.places, slot, next, market);
            let resident = &mut residents[slot];
            if deciding {
                let goal = resident.destination(places, &scene);
                let arrived = within(resident.body.position, goal, ARRIVAL_MM);
                if decide(
                    resident,
                    places.trade,
                    arrived,
                    DecisionTime {
                        local,
                        clock,
                        tick: next,
                    },
                    events,
                    &mut source,
                    market,
                    room,
                ) {
                    gathered.push(slot);
                }
            }
            let from = resident.body.position;
            let goal = resident.destination(places, &scene);
            if within(from, goal, ARRIVAL_MM) {
                continue;
            }
            let stride_mm = scene.stride_mm;
            let setting = Setting {
                from,
                goal,
                stride_mm,
            };
            let firm = resident.body.grounded();
            if let Some(to) = self.trail.get(&setting).filter(|_| firm) {
                resident.body.position = to;
            } else {
                let delta = resident.steering(goal, &scene, memo);
                self.terrain.walk(&mut resident.body, delta);
                if firm && resident.body.grounded() {
                    self.trail.learn(setting, resident.body.position);
                }
            }
            let covered = ground_covered(from, resident.body.position);
            resident.skills.travel(covered);
        }
        converse(residents, gathered, told, next, clock);
        spoil_at_midnight(residents, next);
        if !npc_memories.is_empty() && next.is_multiple_of(GOSSIP_INTERVAL_TICKS) {
            self.encoded.npc_memories.clear();
            npc_memories.propagate_gossip_with(
                residents.len(),
                |slot| residents[slot].body.position,
                next,
                GOSSIP_HEARING_RADIUS_MM,
            );
        }
        *tick = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Background, Bond, Building, BuildingKind, Memory, Motivation, Npc, Paving, Personality,
        Region, RegionId, Settlement,
    };
    use serde_json::{Value, json};

    fn bundle() -> WorldBundle {
        seeded(42)
    }

    fn seeded(seed: u64) -> WorldBundle {
        let id = RegionId { seed, x: 0, z: 0 };
        let lot = LotId {
            region: id,
            slot: 0,
        };
        let centre = PositionMm([4_000, 0, 4_000]);
        WorldBundle::new(Region {
            schema: 2,
            generator: 2,
            id,
            side: 3,
            spacing_mm: 4_000,
            water_mm: vec![None; 9],
            heights_mm: vec![0; 9],
            biome_weights: vec![[255, 0, 0, 0]; 9],
            scatter: Vec::new(),
            settlement: Settlement {
                centre,
                plaza: None,
                roads: Vec::new(),
                buildings: vec![Building {
                    id: lot,
                    base: centre,
                    kind: BuildingKind::Cottage,
                    size_mm: [1_000; 3],
                    layers: Vec::new(),
                    resident: Profile {
                        npc: Npc {
                            id: NpcId::Resident(lot),
                            personality: Personality::Patient,
                            background: Background::HillFarmer,
                            motivation: Motivation::FeedNeighbours,
                            memories: vec![Memory::Settled(lot)],
                        },
                        name: "Aya Mori".to_string(),
                        secondary_trait: Personality::Curious,
                        history: "Tended an orchard above the valley.".to_string(),
                        daily_drive: "Dry enough fruit for the thaw.".to_string(),
                        home: lot,
                        workplace: lot,
                    },
                }],
            },
        })
        .unwrap()
    }

    fn forged(bundle: &WorldBundle, edit: impl FnOnce(&mut State)) -> Result<(), &'static str> {
        let mut sim = Simulation::new(bundle, 1)?;
        for _ in 0..TICKS_PER_SECOND * 3 / 2 {
            sim.step(&[])?;
        }
        edit(&mut sim.state);
        Simulation::restore(bundle, &sim.save().unwrap()).map(|_| ())
    }

    /// A 7 x 7 wilderness. `ground` marks each sample dry (`.`), steep (`^`,
    /// dry but 3 m above its neighbours) or flooded (`~`).
    fn wilderness(ground: [&str; 7]) -> WorldBundle {
        let mut region = bundle().region.clone();
        let cells: Vec<char> = ground.iter().flat_map(|row| row.chars()).collect();
        let height = |cell: &char| match cell {
            '.' => 8_000,
            '^' => 11_000,
            _ => 6_500,
        };
        region.side = 7;
        region.heights_mm = cells.iter().map(height).collect();
        region.water_mm = cells.iter().map(|c| (*c == '~').then_some(7_000)).collect();
        region.biome_weights = vec![[255, 0, 0, 0]; cells.len()];
        region.settlement.centre = PositionMm([12_000, 6_500, 12_000]);
        region.settlement.buildings.clear();
        WorldBundle::new(region).unwrap()
    }

    #[test]
    fn a_flooded_centre_spawns_on_the_nearest_dry_gentle_ground() {
        let spawn = |ground| {
            let sim = Simulation::new(&wilderness(ground), 1).unwrap();
            assert_eq!(sim.actor(0), Some(sim.stall()));
            let PositionMm([x, _, z]) = sim.stall();
            [x, z]
        };
        let lake = "~~~~~~~";
        // A dry centre stays, even with a lake on every side.
        let island = [lake, lake, lake, "~~~.~~~", lake, lake, lake];
        assert_eq!(spawn(island), [12_000, 12_000]);
        // Nearest wins, then the first in row-major order.
        let shores = [
            lake, "~.~~~~~", "~~~~~~~", ".~~~~.~", "~~~~~~~", "~~~.~~~", lake,
        ];
        assert_eq!(spawn(shores), [20_000, 12_000]);
        // Gentle ground is preferred to a nearer steep sample.
        let cliff = [lake, "~~~~~.~", lake, "~~~~^~~", lake, lake, lake];
        assert_eq!(spawn(cliff), [20_000, 4_000]);
        let only_cliff = [lake, lake, lake, "~~~~^~~", lake, lake, lake];
        assert_eq!(spawn(only_cliff), [16_000, 12_000]);
        // Border samples lie against the region wall, so they do not count.
        let border = [".......", lake, lake, lake, lake, lake, lake];
        assert_eq!(spawn(border), [12_000, 12_000]);
    }

    #[test]
    fn a_settlement_centre_off_the_terrain_is_rejected() {
        // The terrain is 24 m wide and flooded, with dry ground to move to.
        let lake = "~~~~~~~";
        let mut region = wilderness([lake, "~~.~~~~", lake, lake, lake, lake, lake]).region;
        region.settlement.plaza = Some(Paving {
            centre: PositionMm([12_000, 6_500, 12_000]),
            size_xz_mm: [2_000; 2],
        });
        for off in [i32::MIN, -1, 24_001, i32::MAX] {
            for centre in [[off, 0, 12_000], [12_000, 0, off]] {
                region.settlement.centre = PositionMm(centre);
                let bundle = WorldBundle::new(region.clone()).unwrap();
                let error = Simulation::new(&bundle, 1).err();
                assert_eq!(error, Some("Spawn outside terrain"), "{centre:?}");
            }
        }
    }

    #[test]
    fn restore_rejects_forged_clock_schema_lots_and_bonds() {
        let bundle = bundle();
        assert_eq!(forged(&bundle, |_| {}), Ok(()));
        assert_eq!(
            forged(&bundle, |state| state.schema = 1),
            Err("Unsupported checkpoint schema")
        );
        let invalid = Err("Invalid checkpoint population");
        assert_eq!(forged(&bundle, |state| state.clock.day = 9), invalid);
        assert_eq!(
            forged(&bundle, |state| state.clock.weather = crate::Weather::Storm),
            invalid
        );
        assert_eq!(
            forged(&bundle, |state| state.residents[0].workplace.0[0] += 1),
            invalid
        );
        assert_eq!(
            forged(&bundle, |state| state.residents[0].profile.name.push('!')),
            invalid
        );
        for neighbour in [0, 1] {
            assert_eq!(
                forged(&bundle, |state| {
                    let bonds = &mut state.residents[0].routine.neighbours;
                    bonds.insert(neighbour, Bond::default());
                }),
                invalid
            );
        }
    }

    /// Edit a fresh checkpoint as JSON, reseal its digest and restore it.
    fn resealed(bundle: &WorldBundle, edit: impl FnOnce(&mut Value)) -> Result<(), &'static str> {
        let sim = Simulation::new(bundle, 1)?;
        let mut state = serde_json::to_value(&sim.state).unwrap();
        edit(&mut state);
        let state: State = serde_json::from_value(state).unwrap();
        let bytes = serde_json::to_vec(&(digest(&state).unwrap(), &state)).unwrap();
        Simulation::restore(bundle, &bytes).map(|_| ())
    }

    #[test]
    fn restore_rejects_stamina_and_dodges_no_run_could_reach() {
        let bundle = bundle();
        let with = |stamina: Value, dodge: Value| {
            resealed(&bundle, |state| {
                state["crafters"][0]["stamina"] = stamina;
                state["crafters"][0]["dodge"] = dodge;
            })
        };
        let stamina = |current: u16, delay: u8| json!({"current": current, "delay": delay});
        let dodge = |x: i16, elapsed: u8| json!({"direction": [x, 0], "elapsed": elapsed});
        for (stamina, dodge) in [
            (stamina(420, 30), dodge(1, 1)),
            (stamina(0, 10), dodge(i16::MIN, 21)),
            (stamina(420, 9), Value::Null),
            (stamina(599, 0), Value::Null),
        ] {
            assert_eq!(with(stamina.clone(), dodge.clone()), Ok(()), "{stamina}");
        }
        for (stamina, dodge) in [
            // Over the cap, waiting while full, and a wait past the delay.
            (stamina(601, 0), Value::Null),
            (stamina(600, 1), Value::Null),
            (stamina(420, 31), Value::Null),
            // Not started, over, aimless, unpaid and out of step with the delay.
            (stamina(420, 30), dodge(1, 0)),
            (stamina(420, 9), dodge(1, 22)),
            (stamina(420, 30), dodge(1, u8::MAX)),
            (stamina(420, 30), dodge(0, 1)),
            (stamina(421, 30), dodge(1, 1)),
            (stamina(420, 29), dodge(1, 1)),
            (stamina(420, 0), dodge(1, 5)),
        ] {
            assert_eq!(
                with(stamina.clone(), dodge.clone()),
                Err("Invalid checkpoint population"),
                "{stamina} {dodge}"
            );
        }
        // No dodge shares a tick with a task.
        assert!(
            resealed(&bundle, |state| {
                let crafter = &mut state["crafters"][0];
                crafter["stamina"] = stamina(420, 30);
                crafter["dodge"] = dodge(1, 1);
                crafter["task"] = json!("Gather");
                crafter["progress"] = json!(1);
            })
            .is_err()
        );
    }

    #[test]
    fn restore_rejects_a_dodge_erased_before_its_recovery_ends() {
        let bundle = bundle();
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        sim.step(&[RegionIntent::Dodge([1, 0])]).unwrap();
        let erased = |sim: &Simulation| {
            let stamina = serde_json::to_value(sim.stamina(0).unwrap()).unwrap();
            resealed(&bundle, |state| {
                state["crafters"][0]["stamina"] = stamina;
                state["crafters"][0]["dodge"] = Value::Null;
            })
        };
        let stamina = sim.stamina(0).unwrap();
        assert_eq!((stamina.current(), stamina.regen_delay()), (420, 30));
        let mut refused = 0;
        while sim.dodge(0).is_some() {
            assert_eq!(erased(&sim), Err("Invalid checkpoint population"));
            sim.step(&[]).unwrap();
            refused += 1;
        }
        assert_eq!(refused, 21);
        // The first tick after a real recovery holds the longest legal delay.
        assert_eq!(sim.stamina(0).unwrap().regen_delay(), 9);
        assert_eq!(erased(&sim), Ok(()));
        Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
    }

    #[test]
    fn restore_rejects_unsupported_grounded_bodies_and_needs_above_the_cap() {
        let bundle = bundle();
        let invalid = Err("Invalid checkpoint population");
        assert_eq!(resealed(&bundle, |_| {}), Ok(()));
        let lift = |body: &mut Value, grounded: bool| {
            let y = body["position"][1].as_i64().unwrap();
            body["position"][1] = json!(y + 1_000);
            body["grounded"] = json!(grounded);
        };
        // A body one metre up is falling. It cannot claim support there.
        assert_eq!(
            resealed(&bundle, |s| lift(&mut s["actors"][0], false)),
            Ok(())
        );
        assert_eq!(
            resealed(&bundle, |s| lift(&mut s["actors"][0], true)),
            invalid
        );
        assert_eq!(
            resealed(&bundle, |s| lift(&mut s["residents"][0]["body"], true)),
            invalid
        );
        // Switching the grounded bit off must not allow a body below the floor.
        assert_eq!(
            resealed(&bundle, |s| {
                let body = &mut s["actors"][0];
                body["position"][1] = json!(-500);
                body["grounded"] = json!(false);
            }),
            invalid
        );
        // A supported body has no vertical speed.
        assert_eq!(
            resealed(&bundle, |s| s["actors"][0]["vertical_qmm"] = json!(-11)),
            invalid
        );
        let needs = |value: u16| {
            resealed(&bundle, |s| {
                s["residents"][0]["routine"]["needs"][0] = json!(value)
            })
        };
        assert_eq!(needs(12), Ok(()));
        assert_eq!(needs(13), invalid);
        assert_eq!(needs(u16::MAX), invalid);
    }

    #[test]
    fn plazas_and_lots_outside_the_terrain_are_rejected() {
        let build = |plaza: Option<[i32; 3]>, base: [i32; 3]| {
            let mut region = bundle().region;
            region.settlement.plaza = plaza.map(|centre| Paving {
                centre: PositionMm(centre),
                size_xz_mm: [2_000; 2],
            });
            region.settlement.buildings[0].base = PositionMm(base);
            Simulation::new(&WorldBundle::new(region).unwrap(), 0).map(|_| ())
        };
        let home = [4_000, 0, 4_000];
        // The terrain is 8 m wide.
        assert_eq!(build(Some([8_000, 0, 0]), home), Ok(()));
        for centre in [
            [8_001, 0, 4_000],
            [4_000, 0, -1],
            [i32::MAX, 0, 4_000],
            [4_000, 0, i32::MIN],
        ] {
            assert_eq!(build(Some(centre), home), Err("Plaza outside terrain"));
        }
        for base in [[i32::MAX, 0, 4_000], [4_000, 0, i32::MIN]] {
            assert_eq!(build(None, base), Err("Lot outside terrain"));
        }
    }

    #[test]
    fn residents_walk_the_same_distance_every_second() {
        let rate = u64::from(TICKS_PER_SECOND);
        for start in [0, 1, 59, 60, u64::MAX - rate] {
            let strides: Vec<i32> = (start..start + rate).map(stride_mm).collect();
            assert_eq!(strides.iter().sum::<i32>(), WALK_MM_PER_SECOND as i32);
            assert!(strides.iter().all(|s| (37..=38).contains(s)), "{strides:?}");
        }
    }

    #[test]
    fn remembered_steps_and_routes_change_nothing() {
        let bundle = bundle();
        let [mut kept, mut forgetful] = [(); 2].map(|()| Simulation::new(&bundle, 0).unwrap());
        let day = crate::DAY_SECONDS * u64::from(TICKS_PER_SECOND);
        for tick in 1..=3 * day {
            kept.step(&[]).unwrap();
            forgetful.trail = Trail::default();
            forgetful.routes.fill_with(RouteMemo::default);
            forgetful.step(&[]).unwrap();
            if tick.is_multiple_of(600) {
                assert_eq!(kept.digest().unwrap(), forgetful.digest().unwrap());
            }
        }
        // By now the resident does repeat steps: false memories lead astray.
        kept.trail.mislead();
        assert!((0..day).any(|_| {
            kept.step(&[]).unwrap();
            forgetful.step(&[]).unwrap();
            kept.residents()[0].body != forgetful.residents()[0].body
        }));
    }

    #[test]
    fn checkpoints_from_older_schemas_are_rejected() {
        assert_eq!(CHECKPOINT_SCHEMA, 5);
        for schema in [2, 3, 4, 6] {
            assert_eq!(
                forged(&bundle(), |state| state.schema = schema),
                Err("Unsupported checkpoint schema")
            );
        }
        // A schema 3 state has no crafters or resident skills and does not parse.
        let sim = Simulation::new(&bundle(), 1).unwrap();
        let mut state = serde_json::to_value(&sim.state).unwrap();
        state["schema"] = json!(3);
        state.as_object_mut().unwrap().remove("crafters");
        let bytes = serde_json::to_vec(&("", &state)).unwrap();
        assert!(Simulation::restore(&bundle(), &bytes).is_err());
        // A schema 4 state has no settlement events, hearsay or boundaries.
        let mut state = serde_json::to_value(&sim.state).unwrap();
        state["schema"] = json!(4);
        state.as_object_mut().unwrap().remove("events");
        let bytes = serde_json::to_vec(&("", &state)).unwrap();
        assert!(Simulation::restore(&bundle(), &bytes).is_err());
    }

    #[test]
    fn dormant_catch_up_never_rewinds_and_handles_the_last_second() {
        let mut sim = Simulation::new(&bundle(), 0).unwrap();
        let rate = u64::from(TICKS_PER_SECOND);
        let last_second = u64::MAX / rate * rate;
        sim.state.tick = last_second - 1;
        sim.state.clock = WorldClock::at(sim.region.seed, sim.tick());
        sim.fast_forward(u64::MAX);
        assert_eq!(sim.clock(), WorldClock::at(sim.region.seed, u64::MAX));
        assert_eq!(sim.tick(), u64::MAX);
        let digest = sim.digest().unwrap();
        sim.fast_forward(0);
        sim.fast_forward(u64::MAX);
        assert_eq!(sim.next_tick(), Err("Simulation clock exhausted"));
        assert_eq!(sim.step(&[]), Err("Simulation clock exhausted"));
        assert_eq!(digest, sim.digest().unwrap());
    }

    #[test]
    fn extreme_material_queries_clamp_to_the_nearest_sample() {
        let mut region = bundle().region;
        region.biome_weights[2] = [0, 255, 0, 0];
        region.biome_weights[6] = [0, 0, 255, 0];
        let sim = Simulation::new(&WorldBundle::new(region).unwrap(), 1).unwrap();
        assert_eq!(
            sim.material(PositionMm([i32::MAX, 0, i32::MIN])),
            ItemKind::Clay
        );
        assert_eq!(
            sim.material(PositionMm([i32::MIN, 0, i32::MAX])),
            ItemKind::Ore
        );
    }

    #[test]
    fn resealed_stalls_reject_invalid_origin_duplicates_and_overstock() {
        let bundle = bundle();
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        sim.fast_forward(crate::DAY_SECONDS * u64::from(TICKS_PER_SECOND));
        let piece = sim.market()[0];
        let mut state = serde_json::to_value(&sim.state).unwrap();
        let mut check = |stock: Vec<Item>| {
            state["market"] = json!(stock);
            let parsed: State = serde_json::from_value(state.clone()).unwrap();
            let bytes = serde_json::to_vec(&(digest(&parsed).unwrap(), parsed)).unwrap();
            Simulation::restore(&bundle, &bytes).map(|_| ())
        };
        assert_eq!(check(vec![piece]), Ok(()));
        let invalid = Err("Invalid checkpoint population");
        assert_eq!(check(vec![piece, piece]), invalid);
        assert_eq!(check(vec![Item::raw(ItemKind::Clay)]), invalid);
        let mut wrong = piece;
        wrong.kind = ItemKind::Blade;
        assert_eq!(check(vec![wrong]), invalid);
        wrong = piece;
        let mut lot = ListingId::of(piece).unwrap().maker;
        lot.slot = 255;
        wrong.provenance.as_mut().unwrap().maker_id = crate::Maker::Resident(lot);
        assert_eq!(check(vec![wrong]), invalid);
        let mut pots = |count: usize| {
            let stock = (1..=count).map(|i| {
                let mut item = piece;
                item.provenance.as_mut().unwrap().tick_crafted =
                    i as u64 * u64::from(TICKS_PER_SECOND);
                item
            });
            check(stock.collect())
        };
        // Eight of one kind was also the most any stall held at the older limit.
        assert_eq!(pots(crate::SLOTS_PER_KIND), Ok(()));
        assert_eq!(pots(crate::SLOTS_PER_KIND + 1), invalid);
        assert_eq!(pots(crate::MARKET_CAPACITY + 1), invalid);
    }

    #[test]
    fn region_rejects_two_owners_of_one_resident_piece() {
        let bundle = bundle();
        let mut sim = Simulation::new(&bundle, 2).unwrap();
        sim.fast_forward(crate::DAY_SECONDS * u64::from(TICKS_PER_SECOND));
        for _ in 0..BUY_COST as u32 * TICKS_PER_SECOND {
            sim.step(&[RegionIntent::Gather]).unwrap();
        }
        let listing = ListingId::of(sim.market()[0]).unwrap();
        sim.step(&[RegionIntent::Buy {
            payment: [0, 1, 2],
            listing,
        }])
        .unwrap();
        Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
        sim.state.crafters[1] = sim.state.crafters[0].clone();
        assert_eq!(
            Simulation::restore(&bundle, &sim.save().unwrap()).err(),
            Some("Invalid checkpoint population")
        );
    }

    #[test]
    fn impossible_tasks_cannot_resume_from_a_checkpoint() {
        assert_eq!(
            resealed(&bundle(), |s| {
                let crafter = &mut s["crafters"][0];
                crafter["task"] = json!("Gather");
                crafter["progress"] = json!(1);
                crafter["inventory"]["items"] = json!(vec![
                    crate::Item::raw(ItemKind::Clay);
                    crate::INVENTORY_SLOTS
                ]);
            }),
            Err("Invalid checkpoint population")
        );
        for kind in ["Reed", "Pot"] {
            assert_eq!(
                resealed(&bundle(), |s| {
                    s["crafters"][0]["task"] = json!({"Craft": kind});
                    s["crafters"][0]["progress"] = json!(1);
                }),
                Err("Invalid checkpoint population")
            );
        }
    }

    #[test]
    fn restore_rejects_forged_inventories_skills_tasks_and_bodies_in_walls() {
        let bundle = bundle();
        let invalid = Err("Invalid checkpoint population");
        assert_eq!(resealed(&bundle, |s| s["crafters"] = json!([])), invalid);
        assert_eq!(
            resealed(&bundle, |s| s["crafters"][0]["boosts"] =
                json!({"gathers":4,"crafts":0})),
            invalid
        );
        assert_eq!(
            resealed(&bundle, |s| s["crafters"][0]["streak"] = json!(["Pot", 5])),
            invalid
        );
        assert_eq!(
            resealed(&bundle, |s| s["residents"][0]["routine"]["filled_day"] =
                json!(1)),
            invalid
        );
        // Progress without a task, and a task already past its last tick.
        assert_eq!(
            resealed(&bundle, |s| s["crafters"][0]["progress"] = json!(1)),
            invalid
        );
        let task = |progress: u16| {
            resealed(&bundle, |s| {
                s["crafters"][0]["task"] = json!("Gather");
                s["crafters"][0]["progress"] = json!(progress);
            })
        };
        assert_eq!(task(59), Ok(()));
        assert_eq!(task(60), invalid);
        // An item made by an actor who does not exist, or made in the future.
        let made = |maker_id: usize, tick_crafted: u64, quality: u8| {
            resealed(&bundle, |s| {
                s["crafters"][0]["inventory"]["items"] = json!([{
                    "kind": "Pot",
                    "provenance": {
                        "maker_id": maker_id,
                        "tick_crafted": tick_crafted,
                        "quality": quality,
                        "skill_level": 0,
                    },
                }]);
            })
        };
        assert_eq!(made(0, 0, 30), Ok(()));
        assert_eq!(made(1, 0, 30), invalid);
        assert_eq!(made(0, 1, 30), invalid);
        assert_eq!(made(0, 0, 99), invalid);
        // The house is one metre wide and centred on the settlement.
        let inside = |body: &mut Value| body["position"] = json!([4_000, 850, 4_000]);
        assert_eq!(resealed(&bundle, |s| inside(&mut s["actors"][0])), invalid);
        assert_eq!(
            resealed(&bundle, |s| inside(&mut s["residents"][0]["body"])),
            invalid
        );
    }

    #[test]
    fn a_shortage_sends_the_same_resident_gathering_more() {
        use crate::{WEATHER_PERIOD_SECONDS, Weather};
        let rate = u64::from(TICKS_PER_SECOND);
        let weather = |seed, period: u64| {
            WorldClock::at(seed, period * WEATHER_PERIOD_SECONDS * rate).weather
        };
        // One storm, on the first morning.
        let seed = (0..10_000)
            .find(|&seed| {
                (0..6).all(|period| (weather(seed, period) == Weather::Storm) == (period == 2))
            })
            .unwrap();
        let bundle = seeded(seed);
        let mut short = Simulation::new(&bundle, 0).unwrap();
        while short.local_event().is_none() {
            assert_eq!(short.shortage(), 0);
            short.step(&[]).unwrap();
        }
        // It begins the second the storm passes.
        assert_eq!(short.tick(), 3 * WEATHER_PERIOD_SECONDS * rate);
        assert_eq!(short.local_event(), Some(LocalEvent::SupplyShortage));
        assert_eq!(short.shortage(), crate::SHORTAGE_PER_RESIDENT);
        // The same settlement at the same instant, without the shortage.
        let mut stocked = Simulation::restore(&bundle, &short.save().unwrap()).unwrap();
        stocked.state.events = LocalEvents::default();
        let mut stocked = Simulation::restore(&bundle, &stocked.save().unwrap()).unwrap();
        let routine = |sim: &Simulation| sim.state.residents[0].routine.clone();
        assert_eq!(routine(&short), routine(&stocked));
        let gathers = |sim: &Simulation| routine(sim).completed[Goal::Gather as usize];
        let before = gathers(&short);
        let mut seconds = [0, 0];
        while short.local_event().is_some() {
            short.step(&[]).unwrap();
            stocked.step(&[]).unwrap();
            assert_eq!(stocked.local_event(), None);
            if short.tick().is_multiple_of(rate) {
                seconds[0] += u32::from(routine(&short).goal == Goal::Gather);
                seconds[1] += u32::from(routine(&stocked).goal == Goal::Gather);
            }
        }
        // The resident turned to gathering, met the need and remembers doing it.
        assert!(seconds[0] > seconds[1], "{seconds:?}");
        assert_eq!(
            gathers(&short) - before,
            u32::from(crate::SHORTAGE_PER_RESIDENT)
        );
        assert!(gathers(&short) > gathers(&stocked));
        let relieved = |sim: &Simulation| {
            routine(sim)
                .episodes
                .iter()
                .any(|episode| episode.event == Event::RelievedShortage)
        };
        assert!(relieved(&short) && !relieved(&stocked));
        assert_eq!(short.shortage(), 0);
    }

    #[test]
    fn resealed_commission_receipts_require_actor_work_in_memories_and_hearsay() {
        let bundle = elnath_worldgen::generate(RegionId {
            seed: 8,
            x: 0,
            z: 0,
        })
        .unwrap();
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        let tick = crate::DAY_SECONDS * u64::from(TICKS_PER_SECOND);
        sim.fast_forward(tick);
        let listing = ListingId::of(sim.market()[0]).unwrap();
        let piece = sim.state.market.take(listing).unwrap();
        let mut actor_piece = piece;
        actor_piece.provenance.as_mut().unwrap().maker_id = crate::Maker::Actor(0);

        // Keep an authentic resident gift in every save. Only change the maker
        // on the commission receipt, and reseal the digest on each attempt.
        let check = |sim: &Simulation| Simulation::restore(&bundle, &sim.save().unwrap()).err();
        let invalid = Some("Invalid checkpoint population");
        let clock = sim.state.clock;
        let witness = &mut sim.state.residents[0].routine;
        witness.receive(0, piece, tick, &clock, None);
        witness.fill(0, actor_piece, &clock);
        let receipt = *witness.episodes.last().unwrap();
        let forged = crate::Episode {
            event: Event::FilledCommission {
                from: 0,
                item: piece,
            },
            ..receipt
        };
        assert_eq!(check(&sim), None);
        *sim.state.residents[0].routine.episodes.last_mut().unwrap() = forged;
        assert_eq!(check(&sim), invalid);

        *sim.state.residents[0].routine.episodes.last_mut().unwrap() = receipt;
        let listener = &mut sim.state.residents[1].routine;
        listener.heard = vec![crate::HeardFrom {
            teller: 0,
            witness: 0,
            hops: 1,
            heard: tick,
            episode: receipt,
        }];
        assert_eq!(check(&sim), None);
        sim.state.residents[1].routine.heard[0].episode = forged;
        assert_eq!(check(&sim), invalid);
    }

    #[test]
    fn restore_rejects_forged_events_and_hearsay() {
        let bundle = bundle();
        let invalid = Err("Invalid checkpoint population");
        let events = |edit: fn(&mut Value)| resealed(&bundle, |s| edit(&mut s["events"]));
        // A shortage has an end, and a gathering needs a fair dusk without one.
        assert_eq!(events(|e| e["shortage"] = json!(2)), invalid);
        assert_eq!(events(|e| e["shortage_until"] = json!(9)), invalid);
        assert_eq!(events(|e| e["storm_seconds"] = json!(1)), invalid);
        assert_eq!(events(|e| e["gathering"] = json!(true)), invalid);
        let shortage = |until: u64| {
            forged(&bundle, |state| {
                let mut events = serde_json::to_value(&state.events).unwrap();
                events["shortage"] = json!(2);
                events["shortage_until"] = json!(until);
                state.events = serde_json::from_value(events).unwrap();
            })
        };
        // Saved one second in: over already, running, and longer than any shortage lasts.
        assert_eq!(shortage(1), invalid);
        assert_eq!(shortage(2), Ok(()));
        assert_eq!(shortage(1 + crate::SHORTAGE_SECONDS), Ok(()));
        assert_eq!(shortage(2 + crate::SHORTAGE_SECONDS), invalid);
        // The only resident has nobody to hear anything from.
        for (teller, witness) in [(0, 0), (1, 1)] {
            assert_eq!(
                forged(&bundle, |state| {
                    let clock = state.clock;
                    state.residents[0].routine.heard.push(crate::HeardFrom {
                        teller,
                        witness,
                        hops: 1,
                        heard: 0,
                        episode: crate::Episode {
                            day: clock.day,
                            time: clock.time,
                            weather: clock.weather,
                            event: Event::ShelteredFromStorm,
                        },
                    });
                }),
                invalid
            );
        }
    }

    #[test]
    fn nobody_spawns_inside_a_building() {
        let sim = Simulation::new(&bundle(), 2).unwrap();
        let obstacles = &sim.terrain.obstacles;
        for position in [0, 1].map(|slot| sim.actor(slot).unwrap()) {
            assert!(!obstacles.embeds(position), "{position:?}");
            // The settlement centre is the house. Players start at its door.
            assert_eq!(xz(position), [4_000, 4_950]);
        }
        let resident = &sim.state.residents[0];
        assert!(!obstacles.embeds(resident.position()));
        assert_eq!(sim.doorstep(0), Some([4_000, 4_950]));
        assert_eq!(sim.bench(0), Some([5_500, 4_000]));
        assert_eq!(sim.whereabouts(0), Some(Whereabouts::Home));
    }

    #[test]
    fn unknown_lots_are_rejected() {
        let mut region = bundle().region;
        region.settlement.buildings[0].resident.workplace.slot = 7;
        assert_eq!(
            Simulation::new(&WorldBundle::new(region).unwrap(), 0).err(),
            Some("Resident home or workplace is not a settlement lot")
        );
    }

    #[test]
    fn a_save_from_before_the_cap_loads_with_full_stores_and_round_trips() {
        let bundle = bundle();
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        sim.step(&[]).unwrap();
        sim.state.residents[0].routine.supplies = 200;
        let old = sim.save().unwrap();
        let mut loaded = Simulation::restore(&bundle, &old).unwrap();
        assert_eq!(
            loaded.residents()[0].routine.supplies,
            MAX_RESIDENT_SUPPLIES
        );
        // Only the store changed.
        sim.state.residents[0].routine.supplies = MAX_RESIDENT_SUPPLIES;
        assert_eq!(loaded.save().unwrap(), sim.save().unwrap());
        let mut again = Simulation::restore(&bundle, &loaded.save().unwrap()).unwrap();
        for _ in 0..2 * TICKS_PER_SECOND {
            loaded.step(&[]).unwrap();
            again.step(&[]).unwrap();
        }
        assert_eq!(loaded.save().unwrap(), again.save().unwrap());
    }

    #[test]
    fn a_stepped_midnight_and_a_skipped_one_spoil_the_same_stores() {
        let bundle = bundle();
        for day in 1..=3 {
            let mut stepped = Simulation::new(&bundle, 0).unwrap();
            stepped.fast_forward(day * DAY_TICKS - 1);
            stepped.state.residents[0].routine.supplies = MAX_RESIDENT_SUPPLIES;
            let saved = stepped.save().unwrap();
            let mut skipped = Simulation::restore(&bundle, &saved).unwrap();
            stepped.step(&[]).unwrap();
            skipped.fast_forward(day * DAY_TICKS);
            let store = |sim: &Simulation| sim.residents()[0].routine.supplies;
            assert_eq!(store(&stepped), store(&skipped), "day {day}");
            // One session may also have used a supply in that second.
            assert!((55..=56).contains(&store(&stepped)), "day {day}");
            // Nothing more spoils until the next midnight.
            let before = store(&stepped);
            stepped.step(&[]).unwrap();
            assert_eq!(store(&stepped), before);
        }
    }

    mod economy_invariants;
    mod stall_turnover;
}
