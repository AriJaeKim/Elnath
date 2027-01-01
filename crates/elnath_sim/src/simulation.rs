//! Continuous region simulation. Actor slots and settlement order are stable across ticks.
use crate::{
    Biome, BuildingKind, ClassId, CraftStep, DAY_TICKS, DisciplineId, Disciplines, Event, Goal,
    HeardFrom, Intent, Inventory, Item, ItemKind, ListingId, LocalEvent, LotId,
    MAX_RESIDENT_SUPPLIES, MM_PER_TICK, NpcId, PositionMm, RecipeId, Region, Routine, RulesDigest,
    RulesRegistry, Skill, SkillPrimitiveId, Skills, TICKS_PER_SECOND, VerifiedBundle, WorldBundle,
    WorldClock,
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

mod action_view;
mod check;
mod civics;
mod duels;
mod economy;
mod living;
mod mastery;
mod melee;
mod persist;
mod plots;
mod progression;
mod sanctuary;
mod state;
mod step;
mod techniques;
mod views;
mod wilds;

pub use action_view::{ActionContact, ActionKind, ActionTracker, ActorAction};
pub use civics::{Civics, CivicsView, NoticeEscrow};
pub use duels::{ActiveDuel, DuelOfferRecord, Duels, DuelsView, MAX_ACTIVE_DUELS, MAX_DUEL_OFFERS};
pub use living::{LIVING_REV, LivingRegion};
pub use mastery::MasteryView;
pub(crate) use mastery::{find_input_slots, input_purities_for_slots};
pub use melee::FighterView;
#[cfg(test)]
pub(crate) use persist::RefOrBox;
pub(crate) use persist::{EncodedDelta, RegionDelta};
pub use plots::{MAX_REGION_PLOTS, PlotAction, PlotSiteView, Plots, PlotsView};
pub use progression::ProgressionView;
pub use sanctuary::{SANCTUARY_MARGIN_MM, SanctuaryRect};
pub use techniques::{TechniqueBeltView, TechniqueSlotSummary};
pub use views::{OwnerMastery, RegionBoard};
pub use wilds::{MAX_WILDS_CREATURES, WildlifeView, Wilds, WildsView};

/// Schema 5 adds directed trust, reputation and boundaries, hearsay and the
/// settlement's event state. Schema 4 added each actor's inventory, skills and
/// task, resident skills and gift memories, and assumed solid buildings. Schema 3
/// had none of them and let bodies stand inside houses. Schema 2 counted 30 Hz
/// ticks. All earlier formats are rejected.
pub const CHECKPOINT_SCHEMA: u32 = 5;
/// Explicit rejection string returned by stubbed Gate 0B one-shot intents until
/// Integrator 1 wires `P1-A..D`.
pub const NOT_YET_IMPLEMENTED: &str = "NotYetImplemented";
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

/// Whether a [`RegionIntent`] may be held across ticks or is one-shot per
/// submission sequence so held keys cannot refire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntentCadence {
    Continuous,
    OneShot,
}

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
    /// Invoke a validated skill primitive once (stubbed until P1-A integration).
    UseSkill {
        skill: SkillPrimitiveId,
        target: Option<Target>,
        aim: [i16; 2],
    },
    /// Perform one interactive craft step on a validated recipe (stubbed until P1-B integration).
    CraftAction {
        recipe: RecipeId,
        step: CraftStep,
        option: crate::craft_session::StepOption,
        catalyst: crate::craft_session::Catalyst,
    },
    /// Advance to a validated class definition (stubbed until P1-C integration).
    AdvanceClass {
        class: ClassId,
        confirm: bool,
    },
    /// Set or clear one active discipline training focus slot (stubbed until P1-C integration).
    SetFocus {
        slot: u8,
        discipline: Option<DisciplineId>,
    },
    /// Accept a consensual duel invitation by challenger slot and duel ID (stubbed until P1-D).
    DuelAccept {
        challenger: usize,
        duel_id: u64,
    },
    /// Toggle opt-in frontier PvP consent (stubbed until P1-D integration).
    TogglePvp {
        enabled: bool,
    },
    /// Offer a consensual 1v1 duel to another actor in this region.
    DuelOffer {
        opponent: usize,
    },
    /// Inscribe a composable Skill Forge technique scroll into one belt slot.
    InscribeScroll {
        belt: u8,
        delivery: crate::skill_forge::Delivery,
        footwork: crate::skill_forge::Footwork,
        trigger: crate::skill_forge::Trigger,
        catalyst: crate::skill_forge::Catalyst,
        follow_up: crate::skill_forge::FollowUp,
    },
    /// Execute the technique scroll equipped in `belt`.
    UseTechnique {
        belt: u8,
        target: Option<Target>,
        aim: [i16; 2],
    },
    /// Tend a regional Satoyama tea garden plot.
    TendPlot {
        plot: u8,
        action: PlotAction,
    },
    /// Investigate a story-arc clue in this region.
    InvestigateClue {
        clue: crate::arc::ClueId,
    },
    /// Resolve the active Kishōtenketsu story arc along a peaceful path.
    ResolveArc {
        path: crate::arc::ResolutionPath,
    },
    /// Post a zero-free-text card to the regional noticeboard.
    PostNotice {
        kind: crate::notice::NoticeKind,
        wanted: ItemKind,
        quantity: u8,
        min_quality: u8,
    },
}

impl RegionIntent {
    /// Classify whether this intent may be held or executes at most once per
    /// submission sequence so held keys cannot refire.
    pub fn cadence(self) -> IntentCadence {
        match self {
            Self::Move(_) | Self::Gather | Self::Craft(_) | Self::Barter { .. } => {
                IntentCadence::Continuous
            }
            Self::Greet(_)
            | Self::Help(_)
            | Self::Gift(..)
            | Self::UseItem(_)
            | Self::Expedition { .. }
            | Self::Buy { .. }
            | Self::Dodge(_)
            | Self::UseSkill { .. }
            | Self::CraftAction { .. }
            | Self::AdvanceClass { .. }
            | Self::SetFocus { .. }
            | Self::DuelAccept { .. }
            | Self::TogglePvp { .. }
            | Self::DuelOffer { .. }
            | Self::InscribeScroll { .. }
            | Self::UseTechnique { .. }
            | Self::TendPlot { .. }
            | Self::InvestigateClue { .. }
            | Self::ResolveArc { .. }
            | Self::PostNotice { .. } => IntentCadence::OneShot,
        }
    }

    pub fn is_one_shot(self) -> bool {
        self.cadence() == IntentCadence::OneShot
    }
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

/// Derived, unsaved surface metadata for a region: gathered materials,
/// elevation samples, paved road/plaza footprints, and lazy hydrology/plot
/// site cache. Never serialized into checkpoints or deltas.
struct RegionSurface {
    items: Vec<ItemKind>,
    side: u16,
    heights_mm: Vec<i32>,
    paved: Vec<SanctuaryRect>,
    hydrology: OnceLock<plots::HydrologyCache>,
}

/// The raw material and unsaved surface metadata found across a region.
fn materials(region: &Region) -> RegionSurface {
    const BIOMES: [Biome; 4] = [Biome::Grass, Biome::Dirt, Biome::Rock, Biome::Snow];
    let dominant = |weights: &[u8; 4]| {
        // The first channel wins a tie.
        let strongest = (0..4).rev().max_by_key(|&channel| weights[channel]);
        ItemKind::gathered(BIOMES[strongest.unwrap_or(0)])
    };
    let mut paved = Vec::with_capacity(
        region.settlement.roads.len() + usize::from(region.settlement.plaza.is_some()),
    );
    for road in &region.settlement.roads {
        paved.push(SanctuaryRect::from_centre_size(
            xz(road.centre),
            road.size_xz_mm,
        ));
    }
    if let Some(plaza) = &region.settlement.plaza {
        paved.push(SanctuaryRect::from_centre_size(
            xz(plaza.centre),
            plaza.size_xz_mm,
        ));
    }
    RegionSurface {
        items: region.biome_weights.iter().map(dominant).collect(),
        side: region.side,
        heights_mm: region.heights_mm.clone(),
        paved,
        hydrology: OnceLock::new(),
    }
}

/// The material of the sample nearest `at`.
fn material_at(surface: &RegionSurface, side: i32, spacing_mm: i32, at: PositionMm) -> ItemKind {
    let sample =
        |v: i32| ((v.saturating_add(spacing_mm / 2)) / spacing_mm).clamp(0, side - 1) as usize;
    let [x, _, z] = at.0;
    surface.items[sample(z) * side as usize + sample(x)]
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
    #[serde(default, skip_serializing_if = "LivingRegion::is_empty")]
    living: LivingRegion,
    #[serde(
        default = "elnath_core::builtin_rules_digest",
        skip_serializing_if = "elnath_core::is_builtin_rules_digest",
        with = "elnath_core::rules_digest_serde"
    )]
    rules_digest: RulesDigest,
}

/// See `step::converse` and `step::fast_forward`.
#[derive(Default)]
struct Crowd {
    gathered: Vec<usize>,
    told: Vec<(usize, HeardFrom)>,
    gossip_positions: Vec<(PositionMm, bool)>,
}

pub struct Simulation {
    terrain: Terrain,
    region: crate::RegionId,
    plaza: PositionMm,
    /// Derived non-combat sanctuary footprints. Never saved.
    sanctuary: sanctuary::Sanctuary,
    /// One per resident, in resident order.
    places: Vec<Places>,
    /// Baked from the bundle and never saved.
    navigator: Navigator,
    /// One per resident, in resident order. Routes and A* scratch live outside
    /// the serialized [`State`] and are rebuilt lazily after restore.
    routes: Vec<RouteMemo>,
    /// Derived once from this simulation's immutable region geometry. Never saved.
    wild_spawns: OnceLock<wilds::SpawnTable>,
    /// One per wildlife slot. Never saved: see [`wilds::HomePaths`].
    wild_paths: [Option<wilds::HomePaths>; wilds::MAX_WILDS_CREATURES],
    materials: RegionSurface,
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
    living: Fragment,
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

#[test]
fn resident_replay_matches_fresh_routes_across_64_seeds() {
    let mut digests = Vec::new();
    for seed in 0..64 {
        let bundle = elnath_worldgen::generate(crate::RegionId { seed, x: 0, z: 0 }).unwrap();
        let [mut kept, mut fresh] = [(); 2].map(|()| Simulation::new(&bundle, 0).unwrap());
        for _ in 0..2 * TICKS_PER_SECOND {
            kept.step(&[]).unwrap();
            fresh.routes.fill_with(RouteMemo::default);
            fresh.step(&[]).unwrap();
        }
        let save = kept.save().unwrap();
        assert_eq!(save, fresh.save().unwrap(), "seed {seed}");
        let restored = Simulation::restore(&bundle, &save).unwrap();
        let hash = kept.digest().unwrap();
        assert_eq!(hash, fresh.digest().unwrap(), "seed {seed}");
        assert_eq!(hash, restored.digest().unwrap(), "seed {seed}");
        digests.push(hash);
    }
    // First captured with the original allocating A* on a3c69989. Coyote ticks in
    // the saved bodies moved it; with none, the original digest still matches.
    assert_eq!(
        digest(&digests).unwrap(),
        "58b692bc3c3da9e7aeb93012cd822854617fe3669241160db6ffec9c657f98c7"
    );
}

#[cfg(test)]
mod tests;
