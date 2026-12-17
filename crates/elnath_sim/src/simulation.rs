//! Continuous region simulation. Actor slots and settlement order are stable across ticks.
use crate::{
    Goal, Intent, Npc, NpcId, PositionMm, Routine, TICKS_PER_SECOND, WorldBundle, digest,
    terrain::{Body, Terrain, validate_move},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Resident {
    pub profile: Npc,
    pub routine: Routine,
    home: PositionMm,
    body: Body,
}

impl Resident {
    pub fn position(&self) -> PositionMm {
        self.body.position
    }

    fn destination(&self, state: &[Body], plaza: PositionMm, width: i32) -> [i32; 2] {
        let [x, _, z] = self.home.0;
        let target = match self.routine.goal {
            Goal::Work => [x + 1_500, z],
            Goal::Gather => [x, z + 3_000],
            Goal::Rest => [x, z],
            Goal::Socialize => {
                let [a, _, b] = self
                    .routine
                    .responding_to
                    .map_or(plaza, |i| state[i].position)
                    .0;
                [a, b]
            }
            Goal::Explore => {
                let visits = self.routine.completed[Goal::Explore as usize];
                match visits % 4 {
                    0 => [x - 5_000, z],
                    1 => [x, z - 5_000],
                    2 => [x + 5_000, z],
                    _ => [x, z + 5_000],
                }
            }
        };
        target.map(|v| v.clamp(350, width - 350))
    }

    fn steering(&self, actors: &[Body], plaza: PositionMm, width: i32) -> [i16; 3] {
        let [x, _, z] = self.body.position.0;
        let [tx, tz] = self.destination(actors, plaza, width);
        let (dx, dz) = (i64::from(tx - x), i64::from(tz - z));
        let distance = (dx * dx + dz * dz).isqrt();
        if distance <= 500 {
            [0; 3]
        } else {
            [(dx * 75 / distance) as i16, 0, (dz * 75 / distance) as i16]
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    region_hash: String,
    tick: u64,
    actors: Vec<Body>,
    residents: Vec<Resident>,
}

pub struct Simulation {
    terrain: Terrain,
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
        let plaza = settlement.centre;
        let spawn = terrain.spawn(plaza)?;
        let mut slots = HashMap::new();
        let mut residents = Vec::new();
        for building in &settlement.buildings {
            let profile = building.resident.npc.clone();
            if slots.insert(profile.id, residents.len()).is_some() {
                return Err("Duplicate resident");
            }
            let mut routine = Routine::default();
            routine.decide(&profile, 0, false);
            residents.push(Resident {
                profile,
                routine,
                home: building.base,
                body: terrain.spawn(building.base)?,
            });
        }
        Ok(Self {
            terrain,
            plaza,
            slots,
            state: State {
                region_hash: bundle.blake3.clone(),
                tick: 0,
                actors: vec![spawn; actors],
                residents,
            },
        })
    }

    pub fn tick(&self) -> u64 {
        self.state.tick
    }
    pub fn actor(&self, slot: usize) -> Option<PositionMm> {
        self.state.actors.get(slot).map(|b| b.position)
    }
    pub fn residents(&self) -> &[Resident] {
        &self.state.residents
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
        if state.region_hash != bundle.blake3 || digest(&state).ok() != Some(hash) {
            return Err("Checkpoint digest mismatch");
        }
        let mut sim = Self::new(bundle, state.actors.len())?;
        if state.residents.len() != sim.slots.len()
            || state
                .residents
                .iter()
                .zip(&sim.state.residents)
                .any(|(saved, initial)| {
                    saved.profile != initial.profile
                        || saved.home != initial.home
                        || !saved.routine.valid(state.actors.len(), state.tick)
                        || !sim.terrain.valid(saved.body)
                })
            || state.actors.iter().any(|&body| !sim.terrain.valid(body))
        {
            return Err("Invalid checkpoint population");
        }
        sim.state = state;
        Ok(sim)
    }

    /// One 30 Hz frame. Missing trailing slots idle. Validate the entire input
    /// against pre-tick positions before mutating anything, including memories.
    pub fn step(&mut self, inputs: &[RegionIntent]) -> Result<(), &'static str> {
        use RegionIntent::*;
        let State {
            tick,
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
                Move(delta) => validate_move(delta)?,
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
                    residents[self.slots[&id]]
                        .routine
                        .meet(i, matches!(action, Help(_)), *tick);
                    [0; 3]
                }
                None => [0; 3],
            };
            self.terrain.walk(actor, delta);
        }
        for resident in residents {
            let mut delta = resident.steering(actors, self.plaza, self.terrain.width_mm);
            if next.is_multiple_of(u64::from(TICKS_PER_SECOND)) {
                resident
                    .routine
                    .decide(&resident.profile, next, delta == [0; 3]);
                delta = resident.steering(actors, self.plaza, self.terrain.width_mm);
            }
            self.terrain.walk(&mut resident.body, delta);
        }
        *tick = next;
        Ok(())
    }
}
