//! The flooded road. One command per turn, with travel simulated at 30 Hz.
mod journal;
pub use journal::Journal;

use bevy_ecs::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MM_PER_TICK: u32 = 150;
const OFFER_TICKS: u64 = 900;
const CONTENT: &str = include_str!("../content/valley.json");

#[derive(Debug, Serialize, Deserialize, Resource)]
#[serde(deny_unknown_fields)]
struct Map {
    schema: u32,
    rules: u32,
    revision: u32,
    seed: u32,
    ticks_per_second: u32,
    ridge_mm: u32,
    ford_mm: u32,
    water_mm: u32,
    bridge_mm: u32,
    period_ticks: u32,
    warning_tick: u32,
    surge_tick: u32,
}

impl Map {
    fn parse(source: &str) -> Result<Self, &'static str> {
        let m: Self = serde_json::from_str(source).map_err(|_| "Invalid valley format")?;
        if (m.schema, m.rules, m.revision, m.seed, m.ticks_per_second) != (1, 1, 1, 42, 30)
            || !(0 < m.water_mm
                && m.water_mm < m.ford_mm
                && m.ford_mm < m.ridge_mm
                && m.ridge_mm <= 900_000)
            || !(0 < m.bridge_mm && m.bridge_mm < m.ford_mm)
            || !(0 < m.warning_tick
                && m.warning_tick < m.surge_tick
                && m.surge_tick < m.period_ticks
                && m.period_ticks <= 900)
            || m.water_mm.div_ceil(MM_PER_TICK) > m.surge_tick
        {
            return Err("Invalid valley revision, route or tide");
        }
        Ok(m)
    }
    fn approach_mm(&self) -> u32 {
        (self.ford_mm - self.water_mm) / 2
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
pub enum Actor {
    A,
    B,
}
impl Actor {
    pub fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Intent {
    Join,
    Cache,
    Craft,
    Offer,
    Take,
    Cancel,
    Ridge,
    Ford,
    Wade,
    Wait(u32),
    // The original unit variants always refer to claim 1, including on replay.
    Pickup,
    PickupAt(u64),
    Release(u64),
    Home,
    Deliver,
    DeliverAt(u64),
    Cross,
    Inspect,
    Check,
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub actor: Actor,
    pub id: u64,
    pub action: Intent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Receipt {
    pub carrier: Actor,
    pub maker: Option<Actor>,
    pub tick: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Effect {
    Progress,
    SweptBack,
    Released,
    Repaired(Receipt),
    Filed,
}
pub type Outcome = Result<Effect, &'static str>;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Place {
    #[default]
    Town,
    Bank,
    Depot,
    FarSign,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Inspection {
    #[default]
    Unseen,
    Available,
    Accepted,
    Checked,
    Filed,
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct Player {
    pub place: Place,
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

impl Player {
    pub fn has_active_depot_trip(&self) -> bool {
        self.enrolled && self.place == Place::Depot && self.abandoned_claim.is_none()
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Repair {
    #[default]
    Seeking,
    Carrying {
        carrier: Actor,
        maker: Option<Actor>,
    },
    Open(Receipt),
}

#[derive(Default, Resource, Serialize)]
pub struct Valley {
    pub tick: u64,
    pub repair: Repair,
    players: [Player; 2],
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
    // The receipt is the potter's single witnessed event. A solo maker has both roles.
    pub fn memory(&self, a: Actor) -> &'static str {
        if let Repair::Open(r) = self.repair {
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

// One active movement in this local, turn-based adapter. Each occupied water
// tick checks the flood before moving, including the final step to safety.
#[derive(Resource)]
struct Travel {
    remaining_mm: u32,
    water: bool,
    swept: bool,
}
fn step(mut v: ResMut<Valley>, map: Res<Map>, mut t: ResMut<Travel>) {
    let phase = (v.tick % u64::from(map.period_ticks)) as u32;
    if t.water && phase >= map.surge_tick {
        t.swept = true;
        t.remaining_mm = 0;
    } else {
        t.remaining_mm = t.remaining_mm.saturating_sub(MM_PER_TICK);
    }
    v.tick += 1;
    let now = v.tick;
    for p in &mut v.players {
        if p.offer_until.is_some_and(|end| end <= now) {
            p.offer_until = None;
        }
    }
}

pub struct Game {
    world: World,
    schedule: Schedule,
    replies: BTreeMap<(Actor, u64), (Intent, Outcome)>,
}

impl Game {
    pub fn new() -> Result<Self, &'static str> {
        let mut world = World::new();
        world.insert_resource(Map::parse(CONTENT)?);
        world.init_resource::<Valley>();
        let mut schedule = Schedule::default();
        schedule.add_systems(step);
        Ok(Self {
            world,
            schedule,
            replies: BTreeMap::new(),
        })
    }
    pub fn valley(&self) -> &Valley {
        self.world.resource()
    }
    fn map(&self) -> &Map {
        self.world.resource()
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
    pub fn until_ebb(&self) -> u32 {
        self.map().period_ticks - self.phase()
    }
    pub fn tide(&self) -> &'static str {
        if self.phase() >= self.map().surge_tick {
            "surge"
        } else if self.phase() >= self.map().warning_tick {
            "warning"
        } else {
            "low"
        }
    }
    fn advance(&mut self, mm: u32, water: bool) -> bool {
        self.world.insert_resource(Travel {
            remaining_mm: mm,
            water,
            swept: false,
        });
        while self.world.resource::<Travel>().remaining_mm > 0 {
            self.schedule.run(&mut self.world);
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
        let preparing = seeking && p.enrolled && p.place == Town;
        match action {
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
                self.advance(n * MM_PER_TICK, false);
            }
            Ridge | Ford if preparing && p.offer_until.is_none() => {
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
                self.player_mut(a).place = to;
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
                player.place = Depot;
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
                player.place = Town;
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
                let mut state = self.state();
                state.repair = Repair::Open(receipt);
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
                player.place = if p.place == Town { FarSign } else { Town };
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
            assert!(Map::parse(&source).is_err());
        }
    }
}
