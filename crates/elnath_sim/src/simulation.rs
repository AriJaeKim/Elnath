//! Continuous region simulation. Actor slots and settlement order are stable across ticks.
use crate::{
    Biome, BuildingKind, Event, Goal, Intent, Inventory, Item, ItemKind, ListingId, LocalEvent,
    LotId, MM_PER_TICK, NpcId, PositionMm, Region, Routine, Skill, Skills, TICKS_PER_SECOND,
    WorldBundle, WorldClock,
    craft::{BARTER_COST, Crafter, Task, ground_covered},
    digest,
    events::{LocalEvents, SHORTAGE_GIFT_RELIEF},
    hitbox::{self, Hit, Swing, Target},
    market::Market,
    obstacle::{CLEARANCE_MM, Obstacles},
    social::TrustDecay,
    terrain::{Body, Terrain, validate_move},
};
use crate::{NpcDecisionSource, routine::DecisionTime};
use elnath_core::Resident as Profile;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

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
    /// Trade a specific raw slot for the exact piece displayed at the stall.
    Buy {
        payment: usize,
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
}

/// What every resident steers by this tick.
struct Scene<'a> {
    actors: &'a [Body],
    obstacles: &'a Obstacles,
    plaza: PositionMm,
    width: i32,
    stride_mm: i64,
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

    fn destination(&self, slot: usize, places: &Places, scene: &Scene) -> [i32; 2] {
        let target = match self.routine.goal {
            Goal::Work => places.bench,
            Goal::Gather => places.plot,
            Goal::Rest => places.door,
            Goal::Socialize => match self.routine.responding_to {
                Some(actor) => xz(scene.actors[actor].position),
                None => offset(scene.plaza, PLAZA_RING_MM[slot % PLAZA_RING_MM.len()]),
            },
            Goal::Explore => {
                let visits = self.routine.completed[Goal::Explore as usize];
                let [dx, dz] = match visits % 4 {
                    0 => [-EXPLORE_MM, 0],
                    1 => [0, -EXPLORE_MM],
                    2 => [EXPLORE_MM, 0],
                    _ => [0, EXPLORE_MM],
                };
                [places.door[0] + dx, places.door[1] + dz]
            }
        };
        standing_place(scene.obstacles, scene.width, target)
    }

    fn steering(&self, slot: usize, places: &Places, scene: &Scene) -> [i16; 3] {
        let from = xz(self.body.position);
        let goal = self.destination(slot, places, scene);
        if within(self.body.position, goal, ARRIVAL_MM) {
            return [0; 3];
        }
        // Around any building in the way, one corner at a time.
        let mut next = scene.obstacles.waypoint(from, goal);
        if next == from {
            next = goal;
        }
        let (dx, dz) = (i64::from(next[0] - from[0]), i64::from(next[1] - from[1]));
        let distance = (dx * dx + dz * dz).isqrt().max(1);
        [
            (dx * scene.stride_mm / distance) as i16,
            0,
            (dz * scene.stride_mm / distance) as i16,
        ]
    }
}

/// The nearest place to `target` inside the terrain margin and clear of buildings.
fn standing_place(obstacles: &Obstacles, width: i32, target: [i32; 2]) -> [i32; 2] {
    obstacles.clear_of(target.map(|v| v.clamp(EDGE_MARGIN_MM, width - EDGE_MARGIN_MM)))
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

/// Both ways of advancing the clock call this once for each second they reach,
/// before the settlement's goodwill is summed. A gap of several days is never
/// collapsed, since residents renew trust between its boundaries.
fn fade_trust(decay: Option<TrustDecay>, clock: &WorldClock, residents: &mut [Resident]) {
    if let Some(decay) = decay.filter(|decay| decay.due(clock)) {
        for resident in residents {
            resident.routine.decay_trust(decay);
        }
    }
}

/// Walking distance for the tick that ends at `next`. The walking speed is
/// not a whole number of millimetres per 60 Hz tick, so strides alternate and
/// add up to exactly [`WALK_MM_PER_SECOND`] over every second.
fn stride_mm(next: u64) -> i64 {
    let rate = u64::from(TICKS_PER_SECOND);
    let phase = next % rate;
    let covered = |ticks: u64| ticks * WALK_MM_PER_SECOND / rate;
    (covered(phase + 1) - covered(phase)) as i64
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
    // Omit when off so earlier saves keep their exact digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trust_decay: Option<TrustDecay>,
}

pub struct Simulation {
    terrain: Terrain,
    region: crate::RegionId,
    plaza: PositionMm,
    /// One per resident, in resident order.
    places: Vec<Places>,
    materials: Vec<ItemKind>,
    side: i32,
    spacing_mm: i32,
    // Lookup only. Hash table iteration never orders decisions or serialization.
    slots: HashMap<NpcId, usize>,
    /// Where a new actor stands. An actor away in another region is parked here.
    spawn: Body,
    state: State,
}

/// A resident's saved state without the profile and lots the seed regenerates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResidentDelta {
    routine: Routine,
    skills: Skills,
    body: Body,
}

/// Everything one region holds that its seed does not: its last simulated
/// tick, each resident's routine, skills and body, and the settlement's
/// events. No terrain, profile or lot is in here, only the digest of the
/// bundle this state was simulated on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegionDelta {
    region_hash: String,
    pub tick: u64,
    residents: Vec<ResidentDelta>,
    events: LocalEvents,
    #[serde(default, skip_serializing_if = "Market::is_empty")]
    pub(crate) market: Market,
}

/// One resident's once-a-second decision and the practice it earns. Returns
/// whether the resident spent the last second standing at the plaza.
fn decide(
    resident: &mut Resident,
    trade: Skill,
    arrived: bool,
    time: DecisionTime<'_>,
    events: &mut LocalEvents,
    source: &mut NpcDecisionSource<'_>,
    market: &mut Market,
) -> bool {
    let DecisionTime {
        local,
        clock,
        tick: next,
    } = time;
    let routine = &mut resident.routine;
    let gathered = arrived && routine.goal == Goal::Socialize && routine.responding_to.is_none();
    let profile = &resident.profile;
    let done = (routine.completed[Goal::Gather as usize], routine.goods_made);
    let secondary = Some(profile.secondary_trait);
    routine.decide_amid(time, profile, secondary, arrived, source);
    if routine.completed[Goal::Gather as usize] != done.0 {
        resident.skills.practise(Skill::Foraging);
        if local == Some(LocalEvent::SupplyShortage) {
            events.relieve(1);
            routine.remember(clock, Event::RelievedShortage);
        }
    }
    if routine.goods_made != done.1 {
        market.stock(resident, trade, next);
        resident.skills.practise(trade);
    }
    gathered
}

/// One second of plaza talk among `gathered`. Linear in the crowd: each
/// resident talks to the neighbour a rotating number of places ahead and to
/// the one who chose them.
fn converse(residents: &mut [Resident], gathered: &[usize], next: u64, clock: &WorldClock) {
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
    let mut told = Vec::new();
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
    for (listener, news) in told {
        residents[listener].routine.hear(listener, news);
    }
}

impl Simulation {
    pub fn new(bundle: &WorldBundle, actors: usize) -> Result<Self, &'static str> {
        if !bundle.verify() || actors > MAX_ACTORS {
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
        // A settlement centre under a roof moves to the nearest open ground.
        let [x, z] = obstacles.clear_of(xz(settlement.centre));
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
            let spots = Places {
                door: beside([hx, hz + home.half[1] + CLEARANCE_MM]),
                bench: beside([wx + workplace.half[0] + BENCH_GAP_MM, wz]),
                plot: beside([hx, hz + home.half[1] + PLOT_GAP_MM]),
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
        Ok(Self {
            terrain,
            region: bundle.region.id,
            plaza,
            places,
            materials: materials(&bundle.region),
            side: i32::from(bundle.region.side),
            spacing_mm: bundle.region.spacing_mm as i32,
            slots,
            spawn,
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
                trust_decay: None,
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

    /// The open ground at the settlement centre, also the fallback
    /// exchange point in regions with no workshops.
    pub fn stall(&self) -> PositionMm {
        self.spawn.position
    }

    /// Oldest first. Use ListingId::of to select a piece across ticks.
    pub fn market(&self) -> &[Item] {
        self.state.market.items()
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
        let sample = |v: i32| {
            ((v.saturating_add(self.spacing_mm / 2)) / self.spacing_mm).clamp(0, self.side - 1)
                as usize
        };
        let [x, _, z] = at.0;
        self.materials[sample(z) * self.side as usize + sample(x)]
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
        serde_json::to_vec(&(self.digest()?, &self.state))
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
        // `Atlas` withholds the setting until a region's clock reaches `from_day`.
        if state.trust_decay.is_some_and(|d| !d.valid(state.clock.day)) {
            return Err("Invalid trust decay");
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

    /// Replace a fresh simulation's state with a saved one that fits it.
    fn adopt(mut self, state: State) -> Result<Self, &'static str> {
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
            || !crate::market::unique_ownership(&state.crafters, [&state.market])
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
        sim.state = state;
        Ok(self)
    }

    pub(crate) fn width_mm(&self) -> i32 {
        self.terrain.width_mm
    }

    /// What the seed cannot regenerate. Actors are saved by the atlas.
    pub(crate) fn delta(&self) -> RegionDelta {
        let residents = self.state.residents.iter().map(|resident| ResidentDelta {
            routine: resident.routine.clone(),
            skills: resident.skills,
            body: resident.body,
        });
        RegionDelta {
            region_hash: self.state.region_hash.clone(),
            tick: self.state.tick,
            residents: residents.collect(),
            events: self.state.events.clone(),
            market: self.state.market.clone(),
        }
    }

    /// Rebuild a region from its regenerated bundle and saved delta, with every
    /// actor parked. Rejects whatever `restore` would reject.
    pub(crate) fn rebuild(
        bundle: &WorldBundle,
        actors: usize,
        delta: RegionDelta,
    ) -> Result<Self, &'static str> {
        let sim = Self::new(bundle, actors)?;
        // A changed generator must not put saved residents on different ground.
        if delta.region_hash != bundle.blake3 {
            return Err("Region differs from the one saved");
        }
        if delta.residents.len() != sim.state.residents.len() {
            return Err("Invalid checkpoint population");
        }
        let residents = sim.state.residents.iter().zip(delta.residents);
        let residents = residents.map(|(initial, saved)| Resident {
            routine: saved.routine,
            skills: saved.skills,
            body: saved.body,
            ..initial.clone()
        });
        let state = State {
            schema: CHECKPOINT_SCHEMA,
            region_hash: delta.region_hash,
            tick: delta.tick,
            clock: WorldClock::at(sim.region.seed, delta.tick),
            actors: sim.state.actors.clone(),
            crafters: sim.state.crafters.clone(),
            residents: residents.collect(),
            events: delta.events,
            market: delta.market,
            // World-wide, so the atlas sets it after rebuilding a region.
            trust_decay: None,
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

    /// Stand an arriving actor in this region with what they carry and know.
    /// `body` comes from [`Self::entry`] or a save.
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
        for resident in &mut self.state.residents {
            if resident.routine.responding_to == Some(slot) {
                resident.routine.responding_to = None;
            }
        }
        (body, crafter)
    }

    /// Use the world's trust decay from the next day boundary on.
    pub(crate) fn set_trust_decay(&mut self, decay: Option<TrustDecay>) {
        self.state.trust_decay = decay;
    }

    /// Resident 0 trusts player 0 and neighbour 1 this much and confides in both.
    #[cfg(test)]
    pub(crate) fn befriend(&mut self, trust: u32) {
        let routine = &mut self.state.residents[0].routine;
        let person = routine.people.entry(0).or_default();
        (person.greetings, person.trust) = (1, trust);
        person.boundaries.confides = true;
        let bond = routine.neighbours.entry(1).or_default();
        bond.trust = trust;
        bond.boundaries.confides = true;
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
            trust_decay,
            ..
        } = &mut self.state;
        let elapsed = to.saturating_sub(*tick);
        if elapsed == 0 {
            return;
        }
        let mut gathered = Vec::new();
        for second in *tick / rate + 1..=to / rate {
            let next = second * rate;
            *clock = WorldClock::at(self.region.seed, next);
            fade_trust(*trust_decay, clock, residents);
            let goodwill = residents.iter().map(|r| r.routine.goodwill()).sum();
            events.advance(clock, second, goodwill, residents.len());
            let local = events.active();
            gathered.clear();
            for (slot, (resident, places)) in residents.iter_mut().zip(&self.places).enumerate() {
                if decide(
                    resident,
                    places.trade,
                    true,
                    DecisionTime {
                        local,
                        clock,
                        tick: next,
                    },
                    events,
                    &mut NpcDecisionSource::Authored,
                    market,
                ) {
                    gathered.push(slot);
                }
            }
            converse(residents, &gathered, next, clock);
        }
        let scene = Scene {
            actors,
            obstacles: &self.terrain.obstacles,
            plaza: self.plaza,
            width: self.terrain.width_mm,
            stride_mm: 0,
        };
        let reach_mm = (u128::from(elapsed) * u128::from(WALK_MM_PER_SECOND) / u128::from(rate))
            .min(i64::MAX as u128) as i64;
        for (slot, (resident, places)) in residents.iter_mut().zip(&self.places).enumerate() {
            let [x, z] = resident.destination(slot, places, &scene);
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
                let paid = crafter
                    .inventory()
                    .items()
                    .get(payment)
                    .ok_or("No item in that slot")?;
                if paid.provenance.is_some() {
                    return Err("Market requires a raw material");
                }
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
        let grounds: Vec<(usize, ItemKind)> = inputs
            .iter()
            .enumerate()
            .filter(|(_, input)| matches!(input, Gather))
            .map(|(i, _)| (i, self.material(self.state.actors[i].position)))
            .collect();
        let mut grounds = grounds.into_iter().peekable();
        let State {
            tick,
            clock,
            actors,
            crafters,
            residents,
            events,
            market,
            trust_decay,
            ..
        } = &mut self.state;
        for (i, (actor, crafter)) in actors.iter_mut().zip(crafters.iter_mut()).enumerate() {
            let input = inputs.get(i).copied();
            match input {
                Some(Gather) => {
                    // Raw materials come from the ground the actor stood on before this tick.
                    let ground = grounds.next_if(|&(at, _)| at == i).map(|(_, kind)| kind);
                    crafter.work(Task::Gather, i, *tick, ground.unwrap_or(ItemKind::Reed));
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
                    residents[self.slots[&id]].routine.meet(
                        i,
                        matches!(action, Help(_)),
                        *tick,
                        clock,
                    );
                    [0; 3]
                }
                Some(Buy { payment, listing }) => {
                    // Slot order resolves simultaneous claims. A later buyer
                    // keeps their payment and never gets a different piece.
                    if let Some(item) = market.take(listing) {
                        let paid = crafter.pay(payment, item);
                        let seller = self.slots[&NpcId::Resident(listing.maker)];
                        residents[seller].routine.sell(i, item, paid.kind, clock);
                    }
                    [0; 3]
                }
                Some(UseItem(slot)) => {
                    crafter.consume(slot);
                    [0; 3]
                }
                Some(Gift(id, slot)) => {
                    if let Some(item) = crafter.give(slot) {
                        let resident = &mut residents[self.slots[&id]];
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
            plaza: self.plaza,
            width: self.terrain.width_mm,
            stride_mm: stride_mm(next),
        };
        if deciding {
            *clock = WorldClock::at(self.region.seed, next);
            fade_trust(*trust_decay, clock, residents);
            let goodwill = residents.iter().map(|r| r.routine.goodwill()).sum();
            let second = next / u64::from(TICKS_PER_SECOND);
            events.advance(clock, second, goodwill, residents.len());
        }
        // Every resident decides this second under the same event.
        let local = events.active();
        // Residents who spent the last second standing together at the plaza.
        let mut gathered = Vec::new();
        for (slot, (resident, places)) in residents.iter_mut().zip(&self.places).enumerate() {
            let mut delta = resident.steering(slot, places, &scene);
            if deciding {
                let arrived = delta == [0; 3];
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
                ) {
                    gathered.push(slot);
                }
                delta = resident.steering(slot, places, &scene);
            }
            if delta != [0; 3] {
                let from = resident.body.position;
                self.terrain.walk(&mut resident.body, delta);
                resident
                    .skills
                    .travel(ground_covered(from, resident.body.position));
            }
        }
        converse(residents, &gathered, next, clock);
        *tick = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Background, Bond, Building, BuildingKind, CONFIDE_TRUST, Memory, Motivation, Npc, Paving,
        Personality, Region, RegionId, Settlement,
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

    const DAY: u64 = crate::DAY_SECONDS * TICKS_PER_SECOND as u64;

    /// A settlement that has lived to `tick`, where resident 0 then trusts
    /// player 0 and neighbour 1 fifty points.
    fn town(tick: u64) -> (WorldBundle, Simulation) {
        let id = RegionId {
            seed: 8,
            x: 0,
            z: 0,
        };
        let bundle = elnath_worldgen::generate(id).unwrap();
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        sim.set_trust_decay(Some(TrustDecay::default()));
        sim.fast_forward(tick);
        sim.befriend(50);
        (bundle, sim)
    }

    fn copy(bundle: &WorldBundle, sim: &Simulation) -> Simulation {
        Simulation::restore(bundle, &sim.save().unwrap()).unwrap()
    }

    /// Resident 0's trust in player 0 and neighbour 1, and seconds with the latter.
    fn edges(sim: &Simulation) -> [u32; 3] {
        let routine = &sim.residents()[0].routine;
        let bond = &routine.neighbours[&1];
        [routine.people[&0].trust, bond.trust, bond.seconds]
    }

    #[test]
    fn boundary_fires_once() {
        assert_eq!(DAY, 14_400);
        let (bundle, start) = town(14_340);
        let [.., together] = edges(&start);
        let mut stepped = copy(&bundle, &start);
        while stepped.tick() < 14_460 {
            stepped.step(&[]).unwrap();
            let trust = if stepped.tick() < 14_400 { 50 } else { 49 };
            // Reloading on the boundary must not charge the day again.
            if stepped.tick() == 14_400 {
                stepped = copy(&bundle, &stepped);
            }
            let tick = stepped.tick();
            assert_eq!(edges(&stepped), [trust, trust, together], "tick {tick}");
        }
        let mut skipped = copy(&bundle, &start);
        for (tick, trust) in [(14_399, 50), (14_400, 49), (14_460, 49)] {
            skipped.fast_forward(tick);
            assert_eq!(edges(&skipped), [trust, trust, together], "tick {tick}");
            skipped = copy(&bundle, &skipped);
        }
    }

    #[test]
    fn split_fast_forward_matches() {
        let (bundle, start) = town(DAY / 2);
        let end = start.tick() + 3 * DAY;
        let mut whole = copy(&bundle, &start);
        whole.fast_forward(end);
        assert_eq!(edges(&whole)[0], 47);
        let expected = whole.digest().unwrap();
        for boundary in [DAY, 2 * DAY, 3 * DAY] {
            for split in [
                boundary - 60,
                boundary - 1,
                boundary,
                boundary + 1,
                boundary + 60,
            ] {
                let mut parts = copy(&bundle, &start);
                parts.fast_forward(split);
                parts.fast_forward(end);
                assert_eq!(parts.digest().unwrap(), expected, "split at {split}");
            }
        }
    }

    #[test]
    fn step_and_fast_forward_share_decay() {
        let (bundle, start) = town(DAY - 60);
        let (mut stepped, mut skipped) = (copy(&bundle, &start), copy(&bundle, &start));
        while stepped.tick() < DAY + 60 {
            stepped.step(&[]).unwrap();
        }
        skipped.fast_forward(DAY + 60);
        let bonds = |sim: &Simulation| -> Vec<_> {
            let routines = sim.residents().iter().map(|r| &r.routine);
            routines
                .map(|r| (r.people.clone(), r.neighbours.clone()))
                .collect()
        };
        assert_eq!(bonds(&stepped), bonds(&skipped));
        let together = |sim: &Simulation| -> Vec<u32> {
            let residents = sim.residents().iter();
            residents
                .flat_map(|r| r.routine.neighbours.values().map(|bond| bond.seconds))
                .collect()
        };
        // Nobody socialized, so the whole change is the decay.
        assert_eq!(together(&stepped), together(&start));
        assert_eq!(edges(&stepped)[..2], [49, 49]);
    }

    #[test]
    fn floor_keeps_confidences() {
        let (bundle, mut sim) = town(DAY / 2);
        // Resident 1 trusts the player as much and has stopped confiding.
        let guarded = sim.state.residents[1].routine.people.entry(0).or_default();
        (guarded.greetings, guarded.trust) = (1, 50);
        let confiding = |sim: &Simulation| {
            let bonds = &sim.residents()[0].routine.neighbours;
            bonds[&1].boundaries.confides
        };
        assert!(confiding(&sim));
        for _ in 0..200 {
            sim.fast_forward(sim.tick() + DAY);
        }
        assert_eq!(sim.clock().day, 200);
        let person = |slot: usize| {
            let person = &sim.residents()[slot].routine.people[&0];
            (person.trust, person.boundaries.confides)
        };
        assert_eq!(person(0), (CONFIDE_TRUST, true));
        assert_eq!(person(1), (CONFIDE_TRUST, false));
        assert!(confiding(&sim));
        let (tick, clock) = (sim.tick(), sim.clock());
        let mut teller = sim.residents()[0].routine.clone();
        // Lose the plaza's renewals too: the floor alone keeps the confidence.
        for _ in 0..200 {
            teller.decay_trust(TrustDecay::default());
        }
        assert_eq!(teller.neighbours[&1].trust, CONFIDE_TRUST);
        teller.remember(&clock, Event::RelievedShortage);
        assert!(teller.tell(0, 1, tick, &clock).is_some());
        assert_eq!(copy(&bundle, &sim).digest().unwrap(), sim.digest().unwrap());
    }

    #[test]
    fn restore_rejects_forged_trust_decay() {
        let bundle = bundle();
        let check = |per_day: u32, floor: u32, from_day: u64| {
            forged(&bundle, |state| {
                state.trust_decay = Some(TrustDecay {
                    per_day,
                    floor,
                    from_day,
                });
            })
        };
        assert_eq!(check(1, 2, 0), Ok(()));
        assert_eq!(check(100, 100, 0), Ok(()));
        for (per_day, floor, from_day) in
            [(0, 2, 0), (101, 2, 0), (1, 1, 0), (1, 101, 0), (1, 2, 1)]
        {
            let forged = check(per_day, floor, from_day);
            assert_eq!(forged, Err("Invalid trust decay"));
        }
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        sim.set_trust_decay(Some(TrustDecay::default()));
        let text = String::from_utf8(sim.save().unwrap()).unwrap();
        let extra = text.replace(r#""from_day":0"#, r#""from_day":0,"rate":1"#);
        assert_ne!(extra, text);
        let restored = Simulation::restore(&bundle, extra.as_bytes());
        assert_eq!(restored.err(), Some("Invalid checkpoint"));
    }

    fn forged(bundle: &WorldBundle, edit: impl FnOnce(&mut State)) -> Result<(), &'static str> {
        let mut sim = Simulation::new(bundle, 1)?;
        for _ in 0..TICKS_PER_SECOND * 3 / 2 {
            sim.step(&[])?;
        }
        edit(&mut sim.state);
        Simulation::restore(bundle, &sim.save().unwrap()).map(|_| ())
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
            let strides: Vec<i64> = (start..start + rate).map(stride_mm).collect();
            assert_eq!(strides.iter().sum::<i64>(), WALK_MM_PER_SECOND as i64);
            assert!(strides.iter().all(|s| (37..=38).contains(s)), "{strides:?}");
        }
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
        let stock = (1..=crate::MARKET_CAPACITY + 1)
            .map(|i| {
                let mut item = piece;
                item.provenance.as_mut().unwrap().tick_crafted =
                    i as u64 * u64::from(TICKS_PER_SECOND);
                item
            })
            .collect();
        assert_eq!(check(stock), invalid);
    }

    #[test]
    fn region_rejects_two_owners_of_one_resident_piece() {
        let bundle = bundle();
        let mut sim = Simulation::new(&bundle, 2).unwrap();
        sim.fast_forward(crate::DAY_SECONDS * u64::from(TICKS_PER_SECOND));
        for _ in 0..TICKS_PER_SECOND {
            sim.step(&[RegionIntent::Gather]).unwrap();
        }
        let listing = ListingId::of(sim.market()[0]).unwrap();
        sim.step(&[RegionIntent::Buy {
            payment: 0,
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

    mod economy_invariants;
}
