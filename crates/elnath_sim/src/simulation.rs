//! Continuous region simulation. Actor slots and settlement order are stable across ticks.
use crate::{
    Goal, Intent, LotId, MM_PER_TICK, NpcId, PositionMm, Routine, TICKS_PER_SECOND, WorldBundle,
    WorldClock, digest,
    terrain::{Body, Terrain, validate_move},
};
use elnath_core::Resident as Profile;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Schema 3 counts 60 Hz ticks and stores vertical speed in quarter millimetres.
/// Schema 2 counted 30 Hz ticks. It and the unversioned format before it are rejected.
pub const CHECKPOINT_SCHEMA: u32 = 3;
const WALK_MM_PER_SECOND: u64 = 2_250;
const ARRIVAL_MM: i64 = 500;
/// Residents work beside their bench and gather on the plot behind their home.
const WORK_OFFSET_MM: [i32; 2] = [1_500, 0];
const GATHER_OFFSET_MM: [i32; 2] = [0, 3_000];
const EXPLORE_MM: i32 = 5_000;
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
pub enum RegionIntent {
    Move([i16; 3]),
    Greet(NpcId),
    Help(NpcId),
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
    body: Body,
}

fn offset(from: PositionMm, [dx, dz]: [i32; 2]) -> [i32; 2] {
    let [x, _, z] = from.0;
    [x + dx, z + dz]
}

fn within(a: PositionMm, [x, z]: [i32; 2], reach_mm: i64) -> bool {
    let (dx, dz) = (i64::from(a.0[0] - x), i64::from(a.0[2] - z));
    dx * dx + dz * dz <= reach_mm * reach_mm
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

    fn work_spot(&self) -> [i32; 2] {
        offset(self.workplace, WORK_OFFSET_MM)
    }

    fn destination(&self, slot: usize, state: &[Body], plaza: PositionMm, width: i32) -> [i32; 2] {
        let target = match self.routine.goal {
            Goal::Work => self.work_spot(),
            Goal::Gather => offset(self.home, GATHER_OFFSET_MM),
            Goal::Rest => offset(self.home, [0; 2]),
            Goal::Socialize => match self.routine.responding_to {
                Some(actor) => offset(state[actor].position, [0; 2]),
                None => offset(plaza, PLAZA_RING_MM[slot % PLAZA_RING_MM.len()]),
            },
            Goal::Explore => {
                let visits = self.routine.completed[Goal::Explore as usize];
                offset(
                    self.home,
                    match visits % 4 {
                        0 => [-EXPLORE_MM, 0],
                        1 => [0, -EXPLORE_MM],
                        2 => [EXPLORE_MM, 0],
                        _ => [0, EXPLORE_MM],
                    },
                )
            }
        };
        target.map(|v| v.clamp(EDGE_MARGIN_MM, width - EDGE_MARGIN_MM))
    }

    fn steering(
        &self,
        slot: usize,
        actors: &[Body],
        plaza: PositionMm,
        width: i32,
        stride_mm: i64,
    ) -> [i16; 3] {
        let [x, _, z] = self.body.position.0;
        let [tx, tz] = self.destination(slot, actors, plaza, width);
        let (dx, dz) = (i64::from(tx - x), i64::from(tz - z));
        let distance = (dx * dx + dz * dz).isqrt();
        if distance <= ARRIVAL_MM {
            [0; 3]
        } else {
            [
                (dx * stride_mm / distance) as i16,
                0,
                (dz * stride_mm / distance) as i16,
            ]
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
    residents: Vec<Resident>,
}

pub struct Simulation {
    terrain: Terrain,
    seed: u64,
    plaza: PositionMm,
    // Lookup only. Hash table iteration never orders decisions or serialization.
    slots: HashMap<NpcId, usize>,
    state: State,
}

impl Simulation {
    pub fn new(bundle: &WorldBundle, actors: usize) -> Result<Self, &'static str> {
        if !bundle.verify() || actors > 1_000_000 {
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
        let spawn = terrain.spawn(settlement.centre)?;
        let mut lots = HashMap::<LotId, PositionMm>::new();
        for building in &settlement.buildings {
            if !terrain.contains(building.base) {
                return Err("Lot outside terrain");
            }
            if lots.insert(building.id, building.base).is_some() {
                return Err("Duplicate lot");
            }
        }
        let mut slots = HashMap::new();
        let mut residents = Vec::new();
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
            let mut routine = Routine::default();
            routine.decide(&profile, Some(profile.secondary_trait), &clock, 0, false);
            residents.push(Resident {
                body: terrain.spawn(home)?,
                profile,
                routine,
                home,
                workplace,
            });
        }
        Ok(Self {
            terrain,
            seed,
            plaza,
            slots,
            state: State {
                schema: CHECKPOINT_SCHEMA,
                region_hash: bundle.blake3.clone(),
                tick: 0,
                clock,
                actors: vec![spawn; actors],
                residents,
            },
        })
    }

    pub fn tick(&self) -> u64 {
        self.state.tick
    }
    /// Day, time of day and weather at the current tick.
    pub fn clock(&self) -> WorldClock {
        self.state.clock
    }
    /// Where residents gather: the settlement plaza, or its centre without one.
    pub fn plaza(&self) -> PositionMm {
        self.plaza
    }
    pub fn actor(&self, slot: usize) -> Option<PositionMm> {
        self.state.actors.get(slot).map(|b| b.position)
    }
    pub fn residents(&self) -> &[Resident] {
        &self.state.residents
    }
    pub fn slot(&self, id: NpcId) -> Option<usize> {
        self.slots.get(&id).copied()
    }
    pub fn whereabouts(&self, slot: usize) -> Option<Whereabouts> {
        let resident = self.state.residents.get(slot)?;
        let at = resident.position();
        Some(if within(at, offset(resident.home, [0; 2]), AT_LOT_MM) {
            Whereabouts::Home
        } else if within(at, resident.work_spot(), AT_LOT_MM) {
            Whereabouts::Workplace
        } else if within(at, offset(self.plaza, [0; 2]), AT_PLAZA_MM) {
            Whereabouts::Plaza
        } else {
            Whereabouts::Outdoors
        })
    }
    pub fn digest(&self) -> serde_json::Result<String> {
        digest(&self.state)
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
        let mut sim = Self::new(bundle, state.actors.len())?;
        let (actors, population) = (state.actors.len(), state.residents.len());
        if state.clock != WorldClock::at(sim.seed, state.tick)
            || population != sim.slots.len()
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
                        || !saved
                            .routine
                            .valid(actors, population, state.tick, state.clock.day)
                        || !sim.terrain.valid(saved.body)
                })
            || state.actors.iter().any(|&body| !sim.terrain.valid(body))
        {
            return Err("Invalid checkpoint population");
        }
        sim.state = state;
        Ok(sim)
    }

    /// One 60 Hz frame. Missing trailing slots idle. Validate the entire input
    /// against pre-tick positions before mutating anything, including memories.
    pub fn step(&mut self, inputs: &[RegionIntent]) -> Result<(), &'static str> {
        use RegionIntent::*;
        let State {
            tick,
            clock,
            actors,
            residents,
            ..
        } = &mut self.state;
        let next = tick.checked_add(1).ok_or("Simulation clock exhausted")?;
        if inputs.len() > actors.len() {
            return Err("Unknown actor");
        }
        for (actor, input) in actors.iter().zip(inputs) {
            match *input {
                Move(delta) => validate_move(delta, MM_PER_TICK)?,
                Help(id) | Greet(id) => {
                    let slot = *self.slots.get(&id).ok_or("Unknown resident")?;
                    let target = residents[slot].position().0;
                    let distance_sq = actor
                        .position
                        .0
                        .into_iter()
                        .zip(target)
                        .map(|(a, b)| i64::from(a - b).pow(2))
                        .sum::<i64>();
                    if distance_sq > 2_000_i64.pow(2) {
                        return Err("Outside interaction range");
                    }
                }
            }
        }
        for (i, actor) in actors.iter_mut().enumerate() {
            let delta = match inputs.get(i).copied() {
                Some(Move(delta)) => delta,
                Some(action @ (Help(id) | Greet(id))) => {
                    residents[self.slots[&id]].routine.meet(
                        i,
                        matches!(action, Help(_)),
                        *tick,
                        clock,
                    );
                    [0; 3]
                }
                None => [0; 3],
            };
            self.terrain.walk(actor, delta);
        }
        let (plaza, width) = (self.plaza, self.terrain.width_mm);
        let deciding = next.is_multiple_of(u64::from(TICKS_PER_SECOND));
        let stride = stride_mm(next);
        if deciding {
            *clock = WorldClock::at(self.seed, next);
        }
        // Residents who spent the last second standing together at the plaza.
        let mut gathered = Vec::new();
        for (slot, resident) in residents.iter_mut().enumerate() {
            let mut delta = resident.steering(slot, actors, plaza, width, stride);
            if deciding {
                let arrived = delta == [0; 3];
                let routine = &mut resident.routine;
                if arrived && routine.goal == Goal::Socialize && routine.responding_to.is_none() {
                    gathered.push(slot);
                }
                let profile = &resident.profile;
                routine.decide(profile, Some(profile.secondary_trait), clock, next, arrived);
                delta = resident.steering(slot, actors, plaza, width, stride);
            }
            self.terrain.walk(&mut resident.body, delta);
        }
        // Linear in the crowd: each resident talks to the neighbour a rotating
        // number of places ahead and to the one who chose them.
        let crowd = gathered.len();
        if crowd >= 2 {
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
        let id = RegionId {
            seed: 42,
            x: 0,
            z: 0,
        };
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
    fn checkpoints_from_the_30_hz_schema_are_rejected() {
        assert_eq!(CHECKPOINT_SCHEMA, 3);
        assert_eq!(
            forged(&bundle(), |state| state.schema = 2),
            Err("Unsupported checkpoint schema")
        );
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
}
