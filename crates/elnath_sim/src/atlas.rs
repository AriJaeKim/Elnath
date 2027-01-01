//! One growing world of regions on a single seed. A region is generated the
//! first time an actor walks into it, simulated at 60 Hz only while an actor
//! stands in it, and caught up in whole seconds when one returns. A save holds
//! what the seed cannot regenerate and no terrain.
use crate::{
    Actor, BridgeState, Command, Crafter, ExpeditionPack, Hit, Outcome, PositionMm, Receipt,
    RegionId, RegionIntent, RulesDigest, Simulation, Swing, Target, VerifiedBundle, WorldBundle,
    WorldClock, digest,
    expedition::{Expedition, Log},
    seal,
    simulation::{EncodedDelta, MAX_ACTORS, RegionDelta},
    terrain::Body,
};
use serde::{Deserialize, Serialize};
use serde_json::value::{RawValue, to_raw_value};
use std::{
    borrow::Cow,
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::OnceLock,
};

pub const ATLAS_SCHEMA: u32 = 1;
/// An actor this close to a region edge who keeps moving outward crosses it and
/// arrives this far inside the neighbour. A capsule stops 310 mm from the wall,
/// so the crossing is a step of twice this distance in world space. Where that
/// point is under water or in a building, they arrive on the nearest dry ground.
pub const BORDER_REACH_MM: i32 = 400;
/// Empty regions kept in memory so that stepping back over a border costs no
/// generation. The longest-empty one beyond this is reduced to its delta.
pub const DORMANT_LOADED_MAX: usize = 8;
/// Regions staged ahead of a crossing.
pub const PREFETCH_CACHE_MAX: usize = 8;

/// Size hint for an occupied region, whose JSON length is not known yet.
const TYPICAL_REGION_BYTES: usize = 16 * 1024;

/// Region column and row, `[x, z]`, as in [`RegionId`].
pub type RegionCoord = [i32; 2];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionStatus {
    /// An actor stands here. The region steps every tick.
    Active,
    /// Nobody is here. The region stopped at tick `since`.
    Dormant { since: u64 },
}

/// One actor's attempt to cross a border this tick. A refused actor stays put.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crossing {
    pub actor: usize,
    pub from: RegionCoord,
    pub to: RegionCoord,
    pub outcome: Result<(), &'static str>,
}

/// Work done by a single digest request. A whole-world hit visits no regions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DigestStats {
    pub atlas_hit: bool,
    pub reused_regions: usize,
    pub encoded_regions: usize,
}

// Only JSON produced from a typed delta is cached. Never splice input bytes
// into the canonical encoding. Evicting terrain preserves this exact delta.
// An occupied region changes every tick, so only its simulation keeps JSON, of
// the parts that did not change.
struct RegionEntry {
    slot: Slot,
    json: OnceLock<Box<RawValue>>,
}

/// One region of a save. Both forms encode to the same bytes.
#[derive(Serialize)]
#[serde(untagged)]
enum RegionJson<'a> {
    Cached(&'a RawValue),
    Active(EncodedDelta<'a>),
}

impl RegionEntry {
    fn new(slot: Slot) -> Self {
        Self {
            slot,
            json: OnceLock::new(),
        }
    }

    fn encoded(&self, stats: &mut DigestStats) -> serde_json::Result<Option<RegionJson<'_>>> {
        if let Some(json) = self.json.get() {
            stats.reused_regions += 1;
            return Ok(Some(RegionJson::Cached(json)));
        }
        let json = match &self.slot {
            Slot::Loaded { sim, .. } if sim.tick() == 0 => return Ok(None),
            Slot::Loaded {
                sim,
                occupants: 1..,
            } => {
                stats.encoded_regions += 1;
                return Ok(Some(RegionJson::Active(sim.encoded_delta()?)));
            }
            Slot::Loaded { sim, .. } => to_raw_value(&sim.encoded_delta()?)?,
            Slot::Stored(delta) if delta.tick == 0 => return Ok(None),
            Slot::Stored(delta) => to_raw_value(delta)?,
        };
        stats.encoded_regions += 1;
        Ok(Some(RegionJson::Cached(self.json.get_or_init(|| json))))
    }
}

enum Slot {
    /// Active while `occupants` is above zero, otherwise dormant at the simulation's own tick.
    Loaded {
        sim: Box<Simulation>,
        occupants: usize,
    },
    /// Dormant, reduced to its delta. Checked against the regenerated region on return.
    Stored(RegionDelta<'static>),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ActorSave<C> {
    region: RegionCoord,
    body: Body,
    crafter: C,
}

impl ActorSave<Crafter> {
    fn by_ref(&self) -> ActorSave<&Crafter> {
        ActorSave {
            region: self.region,
            body: self.body,
            crafter: &self.crafter,
        }
    }
}

fn is_zero(v: &u8) -> bool {
    *v == 0
}

/// The whole world as deltas. Regions are in coordinate order. A region that
/// was never simulated is left out, since the seed alone rebuilds it.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Save<'a, D = RegionDelta<'static>, C = Crafter> {
    schema: u32,
    seed: u64,
    tick: u64,
    actors: Vec<ActorSave<C>>,
    regions: Vec<(RegionCoord, D)>,
    // Omit untouched expeditions so schema-1 saves keep their exact digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expedition: Option<Cow<'a, Log>>,
    // Omit built-in rules digest in JSON so legacy 248fc13 saves stay byte-identical.
    #[serde(
        default = "elnath_core::builtin_rules_digest",
        skip_serializing_if = "elnath_core::is_builtin_rules_digest",
        with = "elnath_core::rules_digest_serde"
    )]
    rules_digest: RulesDigest,
    // Omit untouched living-world revision so legacy saves stay byte-identical.
    #[serde(default, skip_serializing_if = "is_zero")]
    living_rev: u8,
}

/// What a caller should generate next, from [`Atlas::prefetch_plan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefetchPlan {
    /// Regions worth generating, the nearest border first.
    pub wanted: Vec<RegionId>,
    /// Cache slots not held by a region an actor is near. Keep no more
    /// requests than this unfinished, counting those from earlier plans.
    pub free: usize,
}

type Source = Box<dyn Fn(RegionId) -> Option<WorldBundle> + Send + Sync>;

pub struct Atlas {
    seed: u64,
    tick: u64,
    rules_digest: RulesDigest,
    living_rev: u8,
    source: Source,
    expedition: Expedition,
    regions: BTreeMap<RegionCoord, RegionEntry>,
    /// Exact number of loaded slots with no occupants. Memory only, rebuilt
    /// through load/occupy on restore. Only an excess needs an eviction scan.
    dormant_loaded: usize,
    #[cfg(test)]
    trim_scans: usize,
    hash: OnceLock<String>,
    /// The region each actor stands in, by actor slot. Every region keeps a
    /// slot for every actor, so residents and maker stamps name the same
    /// player everywhere.
    actors: Vec<RegionCoord>,
    /// Regions that failed to generate or to match their delta. Not retried.
    barred: BTreeMap<RegionCoord, &'static str>,
    /// Regions generated ahead of a crossing, oldest first. This is memory
    /// only: no save or digest reads it.
    staged: VecDeque<VerifiedBundle>,
    /// Dormant regions whose staged terrain did not match their delta. They are
    /// left out of plans, not barred: a crossing still asks `source`. Memory only.
    mismatched: BTreeSet<RegionCoord>,
    /// One region's share of the current frame. Only spares an allocation a tick.
    frame: Vec<RegionIntent>,
}

impl Atlas {
    /// A new world with every actor at the spawn of region `[0, 0]`: its settlement
    /// centre, or the nearest open, dry ground. See [`Simulation::stall`].
    /// `source` generates any region of the seed, as `elnath_worldgen::generate` does.
    pub fn new<E>(
        seed: u64,
        actors: usize,
        source: impl Fn(RegionId) -> Result<WorldBundle, E> + Send + Sync + 'static,
    ) -> Result<Self, &'static str> {
        if actors > MAX_ACTORS {
            return Err("Invalid region or population");
        }
        let mut atlas = Self::empty(seed, 0, source)?;
        atlas.actors = vec![[0; 2]; actors];
        atlas.load([0; 2])?;
        atlas.occupy([0; 2], actors);
        Ok(atlas)
    }

    fn empty<E>(
        seed: u64,
        tick: u64,
        source: impl Fn(RegionId) -> Result<WorldBundle, E> + Send + Sync + 'static,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            expedition: Expedition::new()?,
            seed,
            tick,
            rules_digest: elnath_core::builtin_rules_digest(),
            living_rev: 0,
            source: Box::new(move |id| source(id).ok()),
            regions: BTreeMap::new(),
            dormant_loaded: 0,
            #[cfg(test)]
            trim_scans: 0,
            hash: OnceLock::new(),
            actors: Vec::new(),
            barred: BTreeMap::new(),
            staged: VecDeque::new(),
            mismatched: BTreeSet::new(),
            frame: Vec::new(),
        })
    }

    pub fn bridge(&self) -> BridgeState {
        self.expedition.board()
    }

    pub fn expedition_pack(&self, slot: usize) -> Option<ExpeditionPack> {
        self.actors.get(slot)?;
        Some(self.expedition.pack(Actor::from_seat(slot)?))
    }

    /// The one command that repaired the road, with its receipt. A restored
    /// atlas returns the same pair.
    pub fn repair(&self) -> Option<(Command, Receipt)> {
        self.expedition.repair()
    }

    pub fn expedition_revision(&self) -> usize {
        self.expedition.revision()
    }

    pub fn check(&self, slot: usize, input: RegionIntent) -> Result<(), &'static str> {
        let at = *self.actors.get(slot).ok_or("Unknown actor")?;
        if matches!(input, RegionIntent::Expedition { .. }) {
            Actor::from_seat(slot).ok_or("Observer seat")?;
            if at != [0, 0] {
                return Err("Return to the flooded road region");
            }
            // The region never sees this intent, so its dodge rule applies here.
            let region = self.region(at).ok_or("Actor outside the world")?;
            if region.dodge(slot).is_some() {
                return Err("Still dodging");
            }
            return Ok(());
        }
        self.region(at)
            .ok_or("Actor outside the world")?
            .check(slot, input)
    }

    pub fn seed(&self) -> u64 {
        self.seed
    }
    /// Canonical BLAKE3 digest of the built-in rules registry pinned to this atlas.
    pub fn rules_digest(&self) -> RulesDigest {
        self.rules_digest
    }
    /// Opt-in living-world revision (`0` = legacy/untouched).
    pub fn living_rev(&self) -> u8 {
        self.living_rev
    }
    /// Opt this atlas into the living-world simulation revision ([`crate::LIVING_REV`]).
    /// Not called by [`Atlas::new`]; untouched worlds stay at `living_rev = 0`.
    pub fn enable_living(&mut self) {
        if self.living_rev != crate::LIVING_REV {
            self.living_rev = crate::LIVING_REV;
            self.hash.take();
            for entry in self.regions.values_mut() {
                if let Slot::Loaded { sim, .. } = &mut entry.slot {
                    sim.enable_living();
                    entry.json.take();
                }
            }
        }
    }
    /// The world tick. Every active region is at this tick.
    pub fn tick(&self) -> u64 {
        self.tick
    }
    /// Every region shares this clock and weather.
    pub fn clock(&self) -> WorldClock {
        WorldClock::at(self.seed, self.tick)
    }
    pub fn actors(&self) -> usize {
        self.actors.len()
    }
    /// The region an actor stands in and their position within it.
    pub fn whereabouts(&self, actor: usize) -> Option<(RegionCoord, PositionMm)> {
        let at = *self.actors.get(actor)?;
        Some((at, self.region(at)?.actor(actor)?))
    }
    /// An actor's position in world millimetres. Regions tile along X and Z.
    pub fn world_position(&self, actor: usize) -> Option<[i64; 3]> {
        let (at, position) = self.whereabouts(actor)?;
        let width = i64::from(self.region(at)?.width_mm());
        let [x, y, z] = position.0.map(i64::from);
        Some([
            i64::from(at[0]) * width + x,
            y,
            i64::from(at[1]) * width + z,
        ])
    }
    /// A region held in memory. A dormant one shows the tick it stopped at.
    /// Actor slots of players standing elsewhere are parked at its spawn.
    pub fn region(&self, at: RegionCoord) -> Option<&Simulation> {
        match &self.regions.get(&at)?.slot {
            Slot::Loaded { sim, .. } => Some(sim),
            Slot::Stored(_) => None,
        }
    }
    pub fn status(&self, at: RegionCoord) -> Option<RegionStatus> {
        Some(match &self.regions.get(&at)?.slot {
            Slot::Loaded { occupants: 1.., .. } => RegionStatus::Active,
            Slot::Loaded { sim, .. } => RegionStatus::Dormant { since: sim.tick() },
            Slot::Stored(delta) => RegionStatus::Dormant { since: delta.tick },
        })
    }
    /// Every region generated so far, in coordinate order.
    pub fn visited(&self) -> impl Iterator<Item = RegionCoord> + '_ {
        self.regions.keys().copied()
    }
    /// Dormant regions currently held in memory.
    pub fn dormant_loaded(&self) -> usize {
        self.dormant_loaded
    }

    /// Whether `target` stands in `actor`'s region, in view of `actor`.
    /// `None` for an unknown slot or an actor standing in another region.
    pub fn has_line_of_sight(&self, actor: usize, target: Target) -> Option<bool> {
        let (at, from) = self.whereabouts(actor)?;
        if let Target::Actor(other) = target
            && *self.actors.get(other)? != at
        {
            return None;
        }
        let region = self.region(at)?;
        let to = region.target_position(target)?;
        Some(region.has_line_of_sight(from, to))
    }

    /// Every capsule `actor`'s swing touches in their own region and can be
    /// seen from their capsule centre, nearest first. The actor and slots
    /// parked for players in other regions are left out.
    pub fn query_actors_in_arc(
        &self,
        actor: usize,
        swing: &Swing,
    ) -> Result<Vec<Hit>, &'static str> {
        let (at, origin) = self.whereabouts(actor).ok_or("Unknown actor")?;
        let region = self.region(at).ok_or("Actor outside the world")?;
        let mut hits = region.query_actors_in_arc(origin, swing, Some(Target::Actor(actor)))?;
        hits.retain(|hit| match hit.target {
            Target::Actor(other) => self.actors[other] == at,
            Target::Resident(_) => true,
        });
        Ok(hits)
    }

    /// Regions waiting in the prefetch cache, the next one to be dropped first.
    pub fn prefetched(&self) -> impl Iterator<Item = RegionCoord> + '_ {
        let ids = self.staged.iter().map(|bundle| bundle.region.id);
        ids.map(|id| [id.x, id.z])
    }

    /// Neighbours whose border is within `horizon_mm` of an actor, nearest
    /// first. A diagonal neighbour is as far as the further of its two borders.
    /// Regions in memory, already staged or barred are left out, as are those
    /// whose staged terrain did not match their delta. A dormant
    /// region reduced to its delta is listed, since returning needs its terrain.
    /// An unknown actor has none. Regions a caller is still generating are
    /// listed again until they are staged.
    pub fn prefetch_candidates(&self, actor: usize, horizon_mm: i32) -> Vec<RegionId> {
        let mut near = self.approached([actor], horizon_mm);
        near.retain(|&(_, at)| self.wants(at) && !self.mismatched.contains(&at));
        let near = nearest_first(near, usize::MAX);
        near.into_iter().map(|at| self.id(at)).collect()
    }

    /// The regions to generate next for every actor together. Only the
    /// [`PREFETCH_CACHE_MAX`] nearest count, so a plan never asks for a region
    /// that would push out a nearer one. This changes nothing in the world.
    pub fn prefetch_plan(&self, horizon_mm: i32) -> PrefetchPlan {
        self.prefetch_plan_for(0..self.actors.len(), horizon_mm)
    }

    /// [`Atlas::prefetch_plan`] for some of the actors, such as those with a
    /// connected player. The others cannot walk up to a border, so their
    /// neighbours would only take places in the cache. Unknown actors are
    /// skipped.
    pub fn prefetch_plan_for(
        &self,
        actors: impl IntoIterator<Item = usize>,
        horizon_mm: i32,
    ) -> PrefetchPlan {
        let mut near = self.missing(actors, horizon_mm, PREFETCH_CACHE_MAX);
        let missing = near.len();
        near.retain(|&at| !self.is_staged(at));
        PrefetchPlan {
            free: PREFETCH_CACHE_MAX - (missing - near.len()),
            wanted: near.into_iter().map(|at| self.id(at)).collect(),
        }
    }

    /// Neighbours within `horizon_mm` of any of `actors`, each with its
    /// smallest border gap, in no useful order. See [`nearest_first`].
    fn approached(
        &self,
        actors: impl IntoIterator<Item = usize>,
        horizon_mm: i32,
    ) -> Vec<(i32, RegionCoord)> {
        let mut gaps = BTreeMap::<RegionCoord, i32>::new();
        for actor in actors {
            let Some((from, position)) = self.whereabouts(actor) else {
                continue;
            };
            let width = self.region(from).map_or(0, Simulation::width_mm);
            let [x, _, z] = position.0;
            // Per axis: each neighbouring step and the distance to its border.
            let axis = |at: i32| [(-1, at), (0, 0), (1, width - at)];
            for (step_x, gap_x) in axis(x) {
                for (step_z, gap_z) in axis(z) {
                    let gap = gap_x.max(gap_z);
                    let (Some(x), Some(z)) =
                        (from[0].checked_add(step_x), from[1].checked_add(step_z))
                    else {
                        continue;
                    };
                    let at = [x, z];
                    if at != from && gap <= horizon_mm {
                        let nearest = gaps.entry(at).or_insert(gap);
                        *nearest = gap.min(*nearest);
                    }
                }
            }
        }
        gaps.into_iter().map(|(at, gap)| (gap, at)).collect()
    }

    /// Regions one of `actors` approaches that a crossing would have to
    /// generate, staged or not. The `keep` nearest, nearest first.
    fn missing(
        &self,
        actors: impl IntoIterator<Item = usize>,
        horizon_mm: i32,
        keep: usize,
    ) -> Vec<RegionCoord> {
        let mut near = self.approached(actors, horizon_mm);
        near.retain(|(_, at)| self.needs(*at) && !self.mismatched.contains(at));
        nearest_first(near, keep)
    }

    fn id(&self, [x, z]: RegionCoord) -> RegionId {
        RegionId {
            seed: self.seed,
            x,
            z,
        }
    }

    fn is_staged(&self, at: RegionCoord) -> bool {
        self.prefetched().any(|staged| staged == at)
    }

    /// Whether a crossing into this region would need its terrain.
    fn needs(&self, at: RegionCoord) -> bool {
        self.region(at).is_none() && !self.barred.contains_key(&at)
    }

    /// Whether staging this region could spare a later generation.
    fn wants(&self, at: RegionCoord) -> bool {
        self.needs(at) && !self.is_staged(at)
    }

    /// Keep a region generated elsewhere, such as on a worker thread, for the
    /// crossing that needs it. `Ok(false)` drops one that is in memory, already
    /// staged or barred. An error names a bundle that does not belong here.
    /// The world, its saves and its digests do not change. This hashes the
    /// bundle, and a full cache drops the region staged first. A caller with
    /// verified bundles and a horizon uses [`Atlas::stage_ready`] instead.
    ///
    /// The bundle must come from the same generator as this atlas's `source`.
    /// Its digest proves it is intact, not where it was made.
    pub fn stage_prefetched(&mut self, bundle: WorldBundle) -> Result<bool, String> {
        let bundle = VerifiedBundle::new(bundle).ok_or("Region bundle failed verification")?;
        let staged = self.stage(bundle)?;
        if self.staged.len() > PREFETCH_CACHE_MAX {
            self.staged.pop_front();
        }
        Ok(staged)
    }

    /// Stage finished regions without hashing them again, in [`RegionId`] order
    /// whatever order they finished in. Returns how many are new. One that is no
    /// longer needed is dropped, and one that does not belong here is logged and
    /// dropped. A full cache first drops regions no actor is near, the one
    /// staged first leading, then the farthest of the rest.
    ///
    /// As with [`Atlas::stage_prefetched`], the world, its saves and its
    /// digests do not change, and the bundles must come from the same generator.
    pub fn stage_ready(&mut self, ready: Vec<VerifiedBundle>, horizon_mm: i32) -> usize {
        self.stage_ready_for(ready, 0..self.actors.len(), horizon_mm)
    }

    /// [`Atlas::stage_ready`] for a plan of [`Atlas::prefetch_plan_for`]. Pass
    /// both the same actors, or a full cache may drop what the plan asked for.
    pub fn stage_ready_for(
        &mut self,
        mut ready: Vec<VerifiedBundle>,
        actors: impl IntoIterator<Item = usize>,
        horizon_mm: i32,
    ) -> usize {
        if ready.is_empty() {
            return 0;
        }
        ready.sort_by_key(|bundle| bundle.region.id);
        let mut new = 0;
        for bundle in ready {
            let id = bundle.region.id;
            match self.stage(bundle) {
                Ok(staged) => new += usize::from(staged),
                Err(reason) => eprintln!("prefetched region {id:?} dropped: {reason}"),
            }
        }
        if self.staged.len() > PREFETCH_CACHE_MAX {
            // A staged region can rank past the cache size, so rank them all.
            let near = self.missing(actors, horizon_mm, usize::MAX);
            let rank = |bundle: &VerifiedBundle| {
                let RegionId { x, z, .. } = bundle.region.id;
                let place = near.iter().position(|&at| at == [x, z]);
                place.unwrap_or(usize::MAX)
            };
            while self.staged.len() > PREFETCH_CACHE_MAX {
                let ranks = self.staged.iter().map(rank).enumerate();
                let worst = ranks.max_by_key(|&(age, rank)| (rank, Reverse(age)));
                self.staged.remove(worst.map_or(0, |(age, _)| age));
            }
        }
        new
    }

    /// Append a region to the cache, which the caller then cuts back to size.
    fn stage(&mut self, bundle: VerifiedBundle) -> Result<bool, String> {
        let RegionId { seed, x, z } = bundle.region.id;
        if seed != self.seed {
            return Err(format!("Region of seed {seed} in a world of {}", self.seed));
        }
        let at = [x, z];
        if !self.wants(at) {
            return Ok(false);
        }
        // Refused here, since on arrival it would bar the region for good.
        if let Some(Slot::Stored(delta)) = self.regions.get(&at).map(|entry| &entry.slot)
            && delta.region_hash != bundle.blake3
        {
            self.mismatched.insert(at);
            return Err("Region differs from the one saved".into());
        }
        self.staged.push_back(bundle);
        Ok(true)
    }

    /// A region's terrain, from the prefetch cache if it was staged. Only a
    /// region generated here is hashed here.
    fn obtain(&mut self, at: RegionCoord) -> Result<VerifiedBundle, &'static str> {
        let staged = self.prefetched().position(|staged| staged == at);
        match staged.and_then(|index| self.staged.remove(index)) {
            Some(bundle) => Ok(bundle),
            None => self.generate(at),
        }
    }

    fn generate(&self, at: RegionCoord) -> Result<VerifiedBundle, &'static str> {
        let id = self.id(at);
        let bundle = (self.source)(id).ok_or("Region generation failed")?;
        if bundle.region.id != id {
            return Err("Region source returned another region");
        }
        VerifiedBundle::new(bundle).ok_or("Invalid region or population")
    }

    /// Bring a region into memory at the tick it last stopped, or at tick 0 if new.
    fn load(&mut self, at: RegionCoord) -> Result<(), &'static str> {
        if let Some(reason) = self.barred.get(&at) {
            return Err(reason);
        }
        if self.region(at).is_some() {
            return Ok(());
        }
        let actors = self.actors.len();
        let built = self.obtain(at).and_then(|bundle| {
            match self.regions.get(&at).map(|entry| &entry.slot) {
                Some(Slot::Stored(delta)) => Simulation::rebuild(&bundle, actors, delta.clone()),
                _ => Simulation::from_verified(&bundle, actors),
            }
        });
        match built {
            Ok(mut sim) => {
                let upgraded = self.living_rev != sim.living_rev();
                if self.living_rev != 0 {
                    sim.enable_living();
                }
                self.mismatched.remove(&at);
                let (sim, occupants) = (Box::new(sim), 0);
                let slot = Slot::Loaded { sim, occupants };
                // Loading alone does not change a delta. Even a refused
                // crossing can load a region before entry is checked. Only a
                // new living revision makes the cached JSON and hash suspect.
                if let Some(entry) = self.regions.get_mut(&at) {
                    entry.slot = slot;
                    if upgraded {
                        entry.json.take();
                        self.hash.take();
                    }
                } else {
                    self.regions.insert(at, RegionEntry::new(slot));
                }
                // Count before checking arrival: even a refused landing
                // leaves this terrain loaded.
                self.dormant_loaded += 1;
                Ok(())
            }
            Err(reason) => {
                self.barred.insert(at, reason);
                Err(reason)
            }
        }
    }

    fn sim_mut(&mut self, at: RegionCoord) -> Option<&mut Simulation> {
        let entry = self.regions.get_mut(&at)?;
        self.hash.take();
        entry.json.take();
        match &mut entry.slot {
            Slot::Loaded { sim, .. } => Some(sim),
            Slot::Stored(_) => None,
        }
    }

    /// End the Training Spirit encounter of `slot`, as a player's disconnect
    /// does. Returns whether there was one. A craft session keeps running.
    pub fn end_encounter(&mut self, slot: usize) -> bool {
        let Some(&at) = self.actors.get(slot) else {
            return false;
        };
        let fighter = self.region(at).and_then(|sim| sim.fighter(slot));
        if !fighter.is_some_and(crate::Fighter::has_training_spirit) {
            return false;
        }
        if let Some(sim) = self.sim_mut(at) {
            sim.end_encounter(slot);
        }
        true
    }

    fn occupy(&mut self, at: RegionCoord, arrivals: usize) {
        if let Some(RegionEntry {
            slot: Slot::Loaded { occupants, .. },
            ..
        }) = self.regions.get_mut(&at)
        {
            if *occupants == 0 && arrivals != 0 {
                self.dormant_loaded -= 1;
            }
            *occupants += arrivals;
        }
    }

    fn vacate(&mut self, at: RegionCoord) {
        if let Some(RegionEntry {
            slot: Slot::Loaded { occupants, .. },
            ..
        }) = self.regions.get_mut(&at)
        {
            *occupants -= 1;
            if *occupants == 0 {
                self.dormant_loaded += 1;
            }
        }
    }

    /// One 60 Hz frame of the world, with one intent per actor slot. Missing
    /// trailing slots idle. The whole frame is checked before any region
    /// moves. Only occupied regions step. An actor who walks into a border
    /// then crosses it, and the regions left empty go dormant.
    pub fn step(&mut self, inputs: &[RegionIntent]) -> Result<Vec<Crossing>, &'static str> {
        self.step_with_replies(inputs, |_, _| {})
    }

    /// Turn outcomes are per seat. A lost pickup race never aborts a frame.
    pub fn step_with_replies(
        &mut self,
        inputs: &[RegionIntent],
        reply: impl FnMut(usize, Outcome),
    ) -> Result<Vec<Crossing>, &'static str> {
        self.step_with_refund_policy(inputs, false, reply)
    }

    /// A draining authority rejects trades, posts and gifts before stepping.
    /// Also defer automatic notice refunds, including on dormant arrivals.
    pub fn step_with_refund_policy(
        &mut self,
        inputs: &[RegionIntent],
        defer_refunds: bool,
        mut reply: impl FnMut(usize, Outcome),
    ) -> Result<Vec<Crossing>, &'static str> {
        let next = self
            .tick
            .checked_add(1)
            .ok_or("Simulation clock exhausted")?;
        if inputs.len() > self.actors.len() {
            return Err("Unknown actor");
        }
        for (slot, &input) in inputs.iter().enumerate() {
            self.check(slot, input)?;
        }
        // Rejected frames leave the cache intact. Even a world with no
        // occupied regions changes its tick on a successful step.
        self.hash.take();
        for (at, entry) in &mut self.regions {
            let Slot::Loaded {
                sim,
                occupants: 1..,
            } = &mut entry.slot
            else {
                continue;
            };
            self.frame.clear();
            let here = inputs.iter().zip(&self.actors);
            self.frame.extend(here.map(|(input, region)| {
                if region == at && !matches!(input, RegionIntent::Expedition { .. }) {
                    *input
                } else {
                    RegionIntent::Move([0; 3])
                }
            }));
            entry.json.take();
            sim.step_with_refund_policy(
                &self.frame,
                crate::NpcDecisionSource::Authored,
                defer_refunds,
            )?;
        }
        // Seat order breaks ties independently of packet order.
        for (slot, &input) in inputs.iter().enumerate() {
            if let RegionIntent::Expedition { id, action } = input {
                let actor = Actor::from_seat(slot).expect("checked expedition seat");
                reply(slot, self.expedition.submit(Command { actor, id, action }));
            }
        }
        self.tick = next;
        let mut crossings = Vec::new();
        for (actor, input) in inputs.iter().enumerate() {
            let RegionIntent::Move([dx, _, dz]) = *input else {
                continue;
            };
            let from = self.actors[actor];
            let Some((_, position)) = self.whereabouts(actor) else {
                continue;
            };
            let width = self.region(from).map_or(0, Simulation::width_mm);
            let [x, _, z] = position.0;
            // Per axis: which neighbour, if any, and where the actor arrives in it.
            let axis = |delta: i16, at: i32| {
                if delta > 0 && at >= width - BORDER_REACH_MM {
                    (1, BORDER_REACH_MM)
                } else if delta < 0 && at <= BORDER_REACH_MM {
                    (-1, width - BORDER_REACH_MM)
                } else {
                    (0, at)
                }
            };
            let ((step_x, entry_x), (step_z, entry_z)) = (axis(dx, x), axis(dz, z));
            if (step_x, step_z) == (0, 0) {
                continue;
            }
            let (Some(to_x), Some(to_z)) =
                (from[0].checked_add(step_x), from[1].checked_add(step_z))
            else {
                continue;
            };
            let to = [to_x, to_z];
            let outcome = self.cross(actor, from, to, [entry_x, entry_z], width, defer_refunds);
            crossings.push(Crossing {
                actor,
                from,
                to,
                outcome,
            });
        }
        if self.dormant_loaded > DORMANT_LOADED_MAX {
            self.trim(DORMANT_LOADED_MAX);
        }
        Ok(crossings)
    }

    fn cross(
        &mut self,
        actor: usize,
        from: RegionCoord,
        to: RegionCoord,
        entry: [i32; 2],
        width: i32,
        defer_refunds: bool,
    ) -> Result<(), &'static str> {
        self.load(to)?;
        let tick = self.tick;
        let living_rev = self.living_rev;
        let mut crafter = self
            .region(from)
            .ok_or("Actor outside the world")?
            .occupant(actor)
            .1
            .clone();
        // A Training Spirit stands on this region's ground, so it stays behind.
        crafter.exit_encounter();
        let arrival = self.region(to).ok_or("Region not loaded")?;
        if arrival.width_mm() != width {
            return Err("Neighbouring regions differ in size");
        }
        let body = arrival.arrival(entry, BORDER_REACH_MM)?;
        // A dormant region catches up only when somebody actually arrives.
        let arrival = self.sim_mut(to).ok_or("Region not loaded")?;
        if living_rev != 0 {
            arrival.enable_living();
        }
        arrival.fast_forward_with_refund_policy(tick, defer_refunds);
        arrival.admit(actor, body, crafter)?;
        if let Some(left) = self.sim_mut(from) {
            left.depart(actor);
        }
        self.vacate(from);
        self.occupy(to, 1);
        self.actors[actor] = to;
        Ok(())
    }

    /// Keep at most `keep` dormant regions in memory. The longest-empty goes
    /// first. This changes memory use only, never a save or a digest.
    fn trim(&mut self, keep: usize) {
        #[cfg(test)]
        {
            self.trim_scans += 1;
        }
        let dormant: Vec<(u64, RegionCoord)> = self
            .regions
            .iter()
            .filter_map(|(at, entry)| match &entry.slot {
                Slot::Loaded { sim, occupants: 0 } => Some((sim.tick(), *at)),
                _ => None,
            })
            .collect();
        debug_assert_eq!(dormant.len(), self.dormant_loaded);
        for (_, at) in eviction_victims(dormant, keep) {
            if let Some(entry) = self.regions.get_mut(&at)
                && let Slot::Loaded { sim, .. } = &entry.slot
            {
                entry.slot = Slot::Stored(sim.delta().into_owned());
                self.dormant_loaded -= 1;
            }
        }
    }

    /// Reduce every dormant region to its delta, dropping its terrain and physics.
    pub fn unload_dormant(&mut self) {
        if self.dormant_loaded != 0 {
            self.trim(0);
        }
    }

    fn snapshot<D>(&self, regions: Vec<(RegionCoord, D)>) -> Save<'_, D, &Crafter> {
        let actors = self.actors.iter().enumerate().filter_map(|(actor, &at)| {
            let (body, crafter) = self.region(at)?.occupant(actor);
            Some(ActorSave {
                region: at,
                body,
                crafter,
            })
        });
        Save {
            schema: ATLAS_SCHEMA,
            seed: self.seed,
            tick: self.tick,
            actors: actors.collect(),
            expedition: self.expedition.snapshot().map(Cow::Borrowed),
            regions,
            rules_digest: self.rules_digest,
            living_rev: self.living_rev,
        }
    }

    fn encoded_regions(
        &self,
        stats: &mut DigestStats,
    ) -> serde_json::Result<Vec<(RegionCoord, RegionJson<'_>)>> {
        let mut regions = Vec::with_capacity(self.regions.len());
        for (&at, entry) in &self.regions {
            if let Some(json) = entry.encoded(stats)? {
                regions.push((at, json));
            }
        }
        Ok(regions)
    }

    /// Profile just the ordered region array. This is not a standalone save.
    pub fn region_deltas_json(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(&self.encoded_regions(&mut DigestStats::default())?)
    }

    /// Reference path for replay audits and benchmarks. Encode and hash every
    /// typed delta without reading or populating either cache.
    pub fn digest_uncached(&self) -> serde_json::Result<String> {
        digest(&self.full_snapshot())
    }

    fn full_snapshot(&self) -> Save<'_, RegionDelta<'_>, &Crafter> {
        let regions = self.regions.iter().map(|(&at, entry)| match &entry.slot {
            Slot::Loaded { sim, .. } => (at, sim.delta()),
            Slot::Stored(delta) => (at, delta.clone()),
        });
        self.snapshot(regions.filter(|(_, delta)| delta.tick > 0).collect())
    }

    /// Hash of the save's content. It does not depend on which dormant
    /// regions happen to be in memory.
    pub fn digest(&self) -> serde_json::Result<String> {
        self.digest_with_stats().map(|(hash, _)| hash)
    }

    /// Same digest with per-call cache work, without any clock or global counters.
    pub fn digest_with_stats(&self) -> serde_json::Result<(String, DigestStats)> {
        let mut stats = DigestStats::default();
        if let Some(hash) = self.hash.get() {
            stats.atlas_hit = true;
            return Ok((hash.clone(), stats));
        }
        let hash = digest(&self.snapshot(self.encoded_regions(&mut stats)?))?;
        Ok((self.hash.get_or_init(|| hash).clone(), stats))
    }

    /// The world as deltas: the seed, the tick, each actor's region, body,
    /// inventory and skills, and for each simulated region its last tick, its
    /// residents' routines, memories, standing and skills, and its events.
    /// A played expedition adds its command log and final turn digest.
    /// There is no heightfield, water, biome, building or resident profile in it.
    pub fn save(&self) -> serde_json::Result<Vec<u8>> {
        let save = self.snapshot(self.encoded_regions(&mut DigestStats::default())?);
        let delta_bytes = save.regions.iter().map(|(_, region)| match region {
            RegionJson::Cached(json) => json.get().len(),
            RegionJson::Active(_) => TYPICAL_REGION_BYTES,
        });
        // Leave room for coordinates, the envelope and typical actor records.
        let capacity = delta_bytes.sum::<usize>()
            + 32 * save.regions.len()
            + 64 * self.expedition.revision()
            + 512 * (1 + self.actors());
        let Some(hash) = self.hash.get() else {
            let (hash, bytes) = seal(&save, capacity)?;
            self.hash.get_or_init(|| hash);
            return crate::checked_save(bytes);
        };
        let mut bytes = Vec::with_capacity(capacity);
        serde_json::to_writer(&mut bytes, &(hash, save))?;
        crate::checked_save(bytes)
    }

    /// Rebuild a world from `source` and a save. Occupied regions are
    /// regenerated and checked now. A dormant region is regenerated and checked
    /// when an actor next walks into it, and bars the crossing if it does not fit.
    pub fn restore<E>(
        source: impl Fn(RegionId) -> Result<WorldBundle, E> + Send + Sync + 'static,
        bytes: &[u8],
    ) -> Result<Self, &'static str> {
        let (hash, save): (String, Save) = crate::decode_save(bytes, "Invalid atlas save")?;
        if save.schema != ATLAS_SCHEMA {
            return Err("Unsupported atlas schema");
        }
        // Hash the typed content again, never the input bytes, so that a
        // noncanonical encoding cannot vouch for itself. Each region keeps
        // the JSON made here until it next changes.
        let regions = save.regions.iter();
        let encoded = regions
            .map(|(at, delta)| Ok((*at, to_raw_value(delta)?)))
            .collect::<serde_json::Result<Vec<_>>>()
            .map_err(|_| "Atlas digest mismatch")?;
        let canonical = Save {
            schema: save.schema,
            seed: save.seed,
            tick: save.tick,
            actors: save.actors.iter().map(ActorSave::by_ref).collect(),
            regions: encoded,
            expedition: save.expedition.as_deref().map(Cow::Borrowed),
            rules_digest: save.rules_digest,
            living_rev: save.living_rev,
        };
        if digest(&canonical).as_ref().ok() != Some(&hash) {
            return Err("Atlas digest mismatch");
        }
        if save.rules_digest != elnath_core::builtin_rules_digest() {
            return Err("Rules digest mismatch");
        }
        if save.living_rev > crate::LIVING_REV {
            return Err("Unsupported living revision");
        }
        let encoded = canonical.regions;
        let ordered = save.regions.windows(2).all(|pair| pair[0].0 < pair[1].0);
        let valid_region = |(_, delta): &(RegionCoord, RegionDelta)| {
            delta.tick > 0 && delta.tick <= save.tick && !delta.has_empty_bank_or_book()
        };
        if save.actors.len() > MAX_ACTORS || !ordered || !save.regions.iter().all(valid_region) {
            return Err("Invalid atlas regions");
        }
        let living = |(_, delta): &(_, RegionDelta)| delta.living_matches(save.living_rev);
        if !save.regions.iter().all(living) {
            return Err("Mismatched living revision");
        }
        // Check across region boundaries before dormant deltas are parked
        // and the active actors are admitted to their individual regions.
        if !crate::market::unique_ownership(
            save.actors.iter().map(|actor| &actor.crafter),
            save.regions.iter().map(|(_, delta)| &*delta.market),
            save.regions
                .iter()
                .filter_map(|(_, delta)| delta.order_book.as_deref()),
        ) {
            return Err("Duplicate resident piece");
        }
        let mut atlas = Self::empty(save.seed, save.tick, source)?;
        atlas.rules_digest = save.rules_digest;
        atlas.living_rev = save.living_rev;
        if let Some(log) = save.expedition {
            atlas
                .expedition
                .restore(log.into_owned(), save.actors.len())?;
        }
        atlas.actors = save.actors.iter().map(|actor| actor.region).collect();
        // A save from before the supply or known-player caps loads with stores
        // clamped and excess relationships deterministically trimmed. The JSON
        // and hash made from the file no longer describe migrated regions.
        let mut clamped = false;
        let actors = save.actors.len();
        atlas.regions = save
            .regions
            .into_iter()
            .zip(encoded)
            .map(|((at, mut delta), (_, json))| {
                let day = WorldClock::at(save.seed, delta.tick).day;
                let over_people = delta.trim_known_players(actors, day)?;
                let over = delta.clamp_supplies() | over_people;
                clamped |= over;
                let json = if over {
                    OnceLock::new()
                } else {
                    OnceLock::from(json)
                };
                let slot = Slot::Stored(delta);
                Ok((at, RegionEntry { slot, json }))
            })
            .collect::<Result<_, &'static str>>()?;
        for (actor, mut saved) in save.actors.into_iter().enumerate() {
            // Like the caps above, this leaves the file's hash out of date.
            clamped |= saved.crafter.upgrade_legacy_combat();
            let at = saved.region;
            atlas.load(at)?;
            let region = atlas.sim_mut(at).ok_or("Region not loaded")?;
            // An occupied region never stops, so it is at the world tick.
            if region.tick() != save.tick {
                return Err("Occupied region behind the world clock");
            }
            region.admit(actor, saved.body, saved.crafter)?;
            atlas.occupy(at, 1);
        }
        // Only reuse the canonical hash after all restore checks succeeded.
        if !clamped {
            atlas.hash = OnceLock::from(hash);
        }
        Ok(atlas)
    }
}

/// The `keep` nearest regions, by gap and then coordinate. Coordinates are
/// unique, so the order is total. The rest are partitioned off in O(N) and
/// never sorted.
fn nearest_first(mut near: Vec<(i32, RegionCoord)>, keep: usize) -> Vec<RegionCoord> {
    if keep < near.len() {
        near.select_nth_unstable(keep);
        near.truncate(keep);
    }
    near.sort_unstable();
    near.into_iter().map(|(_, at)| at).collect()
}

/// The dormant regions to evict so that `keep` remain, oldest tick first and
/// then lowest coordinate. Coordinates are unique, so the order is total. Only
/// the victims are sorted; the rest are partitioned off in O(N).
fn eviction_victims(mut dormant: Vec<(u64, RegionCoord)>, keep: usize) -> Vec<(u64, RegionCoord)> {
    let excess = dormant.len().saturating_sub(keep);
    if excess > 0 && excess < dormant.len() {
        dormant.select_nth_unstable(excess - 1);
    }
    dormant.truncate(excess);
    dormant.sort_unstable();
    dormant
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DAY_SECONDS, ListingId, RegionIntent::*, TICKS_PER_SECOND};
    use elnath_worldgen::generate;

    mod dormant;

    #[test]
    fn save_limit_precedes_json_and_world_generation() {
        let bytes = vec![0; crate::MAX_SAVE_BYTES + 1];
        let bundle = hamlet(RegionId {
            seed: 42,
            x: 0,
            z: 0,
        })
        .unwrap();
        assert_eq!(
            Atlas::restore(hamlet, &bytes).err(),
            Some(crate::OVERSIZED_SAVE)
        );
        assert_eq!(
            Simulation::restore(&bundle, &bytes).err(),
            Some(crate::OVERSIZED_SAVE)
        );
        for error in [
            crate::market::OrderBook::restore(&bytes).err(),
            crate::hitbox::PracticeDummy::restore(&bytes).err(),
            crate::npc_memory::ResidentMemoryBank::restore(&bytes).err(),
        ] {
            assert_eq!(error, Some(crate::OVERSIZED_SAVE));
        }
        assert_eq!(
            Atlas::restore(hamlet, &bytes[..crate::MAX_SAVE_BYTES]).err(),
            Some("Invalid atlas save")
        );
        assert_eq!(
            crate::checked_save(bytes).unwrap_err().io_error_kind(),
            Some(std::io::ErrorKind::InvalidData)
        );
    }

    #[test]
    fn partial_prefetch_ranking_matches_a_full_sort() {
        let mut state = 0x9e37_79b9_u32;
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        for len in [0, 1, 7, 8, 9, 40, 200] {
            for _ in 0..32 {
                // Few distinct gaps, so ties fall to the unique coordinates.
                let near: Vec<(i32, RegionCoord)> = (0..len)
                    .map(|i| ((random() % 4) as i32, [(random() % 9) as i32 - 4, i]))
                    .collect();
                let mut sorted = near.clone();
                sorted.sort();
                for keep in [0, 1, PREFETCH_CACHE_MAX, len as usize, usize::MAX] {
                    let expected: Vec<_> = sorted.iter().take(keep).map(|&(_, at)| at).collect();
                    assert_eq!(nearest_first(near.clone(), keep), expected, "{len} {keep}");
                }
            }
        }
    }

    #[test]
    fn post_tick_atlas_rejects_empty_subsystems_and_invalid_memories() {
        use crate::{MemoryEvent, MemorySubject, ResidentMemoryBank, simulation::RefOrBox};

        let mut atlas = Atlas::new(8, 1, hamlet).unwrap();
        atlas.step(&[]).unwrap();
        let mut save = atlas.full_snapshot();
        let check = |save: &Save<'_, RegionDelta<'_>, &Crafter>| {
            // Reseal each payload so a bad checksum cannot mask the validation.
            let (_, bytes) = seal(save, 0).unwrap();
            Atlas::restore(hamlet, &bytes).err()
        };
        assert_eq!(check(&save), None);

        save.regions[0].1.npc_memories = Some(RefOrBox::Owned(Box::default()));
        assert_eq!(check(&save), Some("Invalid atlas regions"));
        let mut bank = ResidentMemoryBank::new();
        bank.preallocate_for_residents(2);
        save.regions[0].1.npc_memories = Some(RefOrBox::Owned(Box::new(bank.clone())));
        assert_eq!(check(&save), Some("Invalid atlas regions"));

        bank.record_firsthand(
            0,
            save.tick + 1,
            MemorySubject::Actor(0),
            MemoryEvent::HelpedTask,
            500,
        )
        .unwrap();
        save.regions[0].1.npc_memories = Some(RefOrBox::Borrowed(&bank));
        assert_eq!(check(&save), Some("Invalid checkpoint population"));

        save.regions[0].1.npc_memories = None;
        save.regions[0].1.order_book = Some(RefOrBox::Owned(Box::default()));
        assert_eq!(check(&save), Some("Invalid atlas regions"));
    }

    #[test]
    fn post_tick_atlas_round_trips_omitted_and_sparse_memories() {
        use crate::{MemoryEvent, MemorySubject};

        let mut atlas = Atlas::new(8, 1, hamlet).unwrap();
        atlas.step(&[]).unwrap();
        for populated in [false, true] {
            if populated {
                atlas
                    .sim_mut([0, 0])
                    .unwrap()
                    .record_npc_memory(0, MemorySubject::Actor(0), MemoryEvent::HelpedTask, 500)
                    .unwrap();
            }
            let bytes = atlas.save().unwrap();
            let restored = Atlas::restore(hamlet, &bytes).unwrap();
            let bank = restored.region([0, 0]).unwrap().npc_memories();
            assert_eq!(bank.ring(0).is_some(), populated);
            assert!(bank.ring(1).is_none());
            assert_eq!(
                restored.digest().unwrap(),
                restored.digest_uncached().unwrap()
            );
            let resaved = restored.save().unwrap();
            assert_eq!(resaved, bytes);
            let again = Atlas::restore(hamlet, &resaved).unwrap();
            assert_eq!(again.digest().unwrap(), atlas.digest().unwrap());
        }
    }

    #[test]
    fn atlas_rejects_duplicate_pieces_across_actors_and_dormant_stock() {
        let mut atlas = Atlas::new(8, 2, generate).unwrap();
        atlas.tick = DAY_SECONDS * u64::from(TICKS_PER_SECOND);
        let tick = atlas.tick;
        atlas.sim_mut([0, 0]).unwrap().fast_forward(tick);
        for _ in 0..crate::BUY_COST as u32 * TICKS_PER_SECOND {
            atlas.step(&[Gather]).unwrap();
        }
        let before_market = atlas.full_snapshot().regions[0]
            .1
            .market
            .clone()
            .into_owned();
        let listing = ListingId::of(before_market.items()[0]).unwrap();
        atlas
            .step(&[Buy {
                payment: [0, 1, 2],
                listing,
            }])
            .unwrap();
        Atlas::restore(generate, &atlas.save().unwrap()).unwrap();

        // Carry the piece away, leaving its maker's region dormant.
        for _ in 0..3000 {
            if atlas.whereabouts(0).unwrap().0 == [1, 0] {
                break;
            }
            atlas
                .step(&[Move([crate::MM_PER_TICK as i16, 0, 0]); 2])
                .unwrap();
        }
        assert!(matches!(
            atlas.status([0, 0]),
            Some(RegionStatus::Dormant { .. })
        ));
        let mut save = atlas.full_snapshot();
        let check = |save: &Save<'_, RegionDelta<'_>, &Crafter>| {
            let bytes = serde_json::to_vec(&(digest(save).unwrap(), save)).unwrap();
            Atlas::restore(generate, &bytes).err()
        };
        assert_eq!(check(&save), None);
        let original = save.actors[1].crafter;
        save.actors[1].crafter = save.actors[0].crafter;
        assert_eq!(check(&save), Some("Duplicate resident piece"));
        save.actors[1].crafter = original;
        // Reintroduce the pre-sale stock in the dormant delta.
        save.regions[0].1.market = Cow::Owned(before_market);
        assert_eq!(check(&save), Some("Duplicate resident piece"));
    }

    /// Flat ground 16 m wide with a cottage and a forge beside the spawn, so a
    /// few hundred ticks reach every action and the border.
    fn hamlet(id: RegionId) -> Result<WorldBundle, &'static str> {
        use crate::{Building, BuildingKind, LotId, Region, Settlement};
        let mut region = generate(RegionId { x: 0, z: 0, ..id })
            .map_err(|_| "no terrain")?
            .region;
        let mut resident = region.settlement.buildings[0].resident.clone();
        let mut building = |slot: u8, kind, z| {
            let lot = LotId { region: id, slot };
            resident.npc.id = crate::NpcId::Resident(lot);
            resident.npc.memories = vec![crate::Memory::Settled(lot)];
            (resident.home, resident.workplace) = (lot, lot);
            Building {
                id: lot,
                base: PositionMm([8_000, 0, z]),
                kind,
                size_mm: [2_000, 3_000, 2_000],
                layers: Vec::new(),
                resident: resident.clone(),
            }
        };
        let buildings = vec![
            building(0, BuildingKind::Cottage, 5_800),
            building(1, BuildingKind::Forge, 10_200),
        ];
        region = Region {
            id,
            side: 5,
            spacing_mm: 4_000,
            water_mm: vec![None; 25],
            heights_mm: vec![0; 25],
            biome_weights: vec![[255, 0, 0, 0]; 25],
            scatter: Vec::new(),
            settlement: Settlement {
                centre: PositionMm([8_000, 0, 8_000]),
                plaza: None,
                roads: Vec::new(),
                buildings,
            },
            ..region
        };
        WorldBundle::new(region).map_err(|_| "invalid hamlet")
    }

    #[test]
    fn a_legacy_dodge_loads_and_leaves_no_stale_digest() {
        let mut atlas = Atlas::new(5, 1, hamlet).unwrap();
        atlas.step(&[RegionIntent::Move([0; 3])]).unwrap();
        let (_, mut save): (String, serde_json::Value) =
            serde_json::from_slice(&atlas.save().unwrap()).unwrap();
        let crafter = &mut save["actors"][0]["crafter"];
        crafter["stamina"] = serde_json::json!({"current": 420, "delay": 26});
        crafter["dodge"] = serde_json::json!({"direction": [1, 0], "elapsed": 5});
        let save: Save = serde_json::from_value(save).unwrap();
        let bytes = serde_json::to_vec(&(digest(&save).unwrap(), &save)).unwrap();
        let mut old = Atlas::restore(hamlet, &bytes).unwrap();
        assert_eq!(old.digest().unwrap(), old.digest_uncached().unwrap());
        for _ in 0..60 {
            let again = Atlas::restore(hamlet, &old.save().unwrap()).unwrap();
            assert_eq!(again.digest().unwrap(), old.digest().unwrap());
            old.step(&[RegionIntent::Move([0; 3])]).unwrap();
        }
    }

    /// Two actors whose every tick checks the cached digest against a full one.
    struct Checked {
        atlas: Atlas,
        ticks: u64,
        changes: usize,
        seen: BTreeSet<&'static str>,
    }

    impl Checked {
        fn check(&self, after: &str) {
            let tick = self.atlas.tick;
            let full = self.atlas.digest_uncached().unwrap();
            assert_eq!(self.atlas.digest().unwrap(), full, "{after}, tick {tick}");
            // The cached answer to an unchanged world.
            assert_eq!(self.atlas.digest().unwrap(), full, "{after}, tick {tick}");
        }

        fn step(&mut self, name: &'static str, inputs: [RegionIntent; 2]) -> usize {
            let crossed = self
                .atlas
                .step(&inputs)
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            self.ticks += 1;
            self.seen.insert(name);
            self.check(name);
            if self.ticks.is_multiple_of(20) {
                self.headless_change();
            }
            crossed.len()
        }

        /// Repeat an action until `done`.
        fn until(
            &mut self,
            name: &'static str,
            inputs: [RegionIntent; 2],
            done: impl Fn(&Atlas) -> bool,
        ) {
            for _ in 0..1_200 {
                if done(&self.atlas) {
                    return;
                }
                self.step(name, inputs);
            }
            panic!("{name} never finished");
        }

        /// Wait for a resident to come within reach, then act once.
        fn meet(&mut self, name: &'static str, action: impl Fn(crate::NpcId) -> RegionIntent) {
            for _ in 0..1_200 {
                let sim = self.atlas.region([0; 2]).unwrap();
                let mut people = sim.residents().iter().map(|r| action(r.profile.npc.id));
                if let Some(act) = people.find(|&act| self.atlas.check(0, act).is_ok()) {
                    self.step(name, [act, Move([0; 3])]);
                    return;
                }
                self.step("wait", [Move([0; 3]); 2]);
            }
            panic!("{name}: nobody came");
        }

        /// The writers that no player action reaches.
        fn headless_change(&mut self) {
            use crate::{
                Item, ItemKind::Clay, MarketConfig, MarketParticipant as Who, MemoryEvent,
                MemorySubject, OrderCommand,
            };
            let at = self.atlas.actors[0];
            let turn = self.changes;
            self.changes += 1;
            let sim = self.atlas.sim_mut(at).unwrap();
            let name = match turn % 7 {
                0 => {
                    let subject = MemorySubject::Actor(0);
                    sim.record_npc_memory(0, subject, MemoryEvent::HelpedTask, 500)
                        .unwrap();
                    "record_npc_memory"
                }
                1 => {
                    sim.propagate_npc_gossip(i64::MAX);
                    "propagate_npc_gossip"
                }
                2 => {
                    sim.configure_order_book(MarketConfig {
                        fee_bps: 100 + turn as u16,
                        resident_inventory_cap: None,
                    })
                    .unwrap();
                    "configure_order_book"
                }
                3 => {
                    sim.deposit_market_coins(Who::Actor(0), 500).unwrap();
                    "deposit_market_coins"
                }
                4 => {
                    sim.deposit_market_item(Who::Resident(0), Item::raw(Clay))
                        .unwrap();
                    "deposit_market_item"
                }
                // The actor may have crossed since the deposits, so an order
                // brings its own stock.
                5 => {
                    sim.deposit_market_item(Who::Resident(0), Item::raw(Clay))
                        .unwrap();
                    sim.submit_order_book_command(&OrderCommand::PlaceSell {
                        owner: Who::Resident(0),
                        item_kind: Clay,
                        limit_price: 40,
                        item_indices: vec![0],
                    })
                    .unwrap();
                    "sell order"
                }
                _ => {
                    sim.deposit_market_coins(Who::Actor(0), 500).unwrap();
                    sim.submit_order_book_command(&OrderCommand::PlaceBuy {
                        owner: Who::Actor(0),
                        item_kind: Clay,
                        limit_price: 50,
                        quantity: 1,
                    })
                    .unwrap();
                    "buy order"
                }
            };
            self.seen.insert(name);
            self.check(name);
        }
    }

    #[test]
    fn the_cached_digest_is_the_full_digest_after_every_kind_of_change() {
        use crate::{Intent, ItemKind::*};
        const DAY: u64 = crate::DAY_TICKS;
        const EAST: RegionIntent = Move([crate::MM_PER_TICK as i16, 0, 0]);
        const WEST: RegionIntent = Move([-(crate::MM_PER_TICK as i16), 0, 0]);
        const STAY: RegionIntent = Move([0; 3]);
        let mut atlas = Atlas::new(8, 2, hamlet).unwrap();
        // A stocked stall, with a midnight inside the run.
        atlas.tick = 6 * DAY - 150;
        let start = atlas.tick;
        atlas.sim_mut([0; 2]).unwrap().fast_forward(start);
        let mut world = Checked {
            atlas,
            ticks: 0,
            changes: 0,
            seen: BTreeSet::new(),
        };
        world.check("fast_forward");
        let held = |atlas: &Atlas, kind| {
            let bag = atlas.region([0; 2]).unwrap().inventory(0).unwrap();
            bag.items().iter().position(|item| item.kind == kind)
        };
        let count = |atlas: &Atlas| {
            let bag = atlas.region([0; 2]).unwrap().inventory(0).unwrap();
            bag.items().len()
        };

        let turn = RegionIntent::Expedition {
            id: 0,
            action: Intent::Join,
        };
        world.step("expedition", [turn; 2]);
        world.until("gather", [Gather; 2], |atlas| count(atlas) == 8);
        let barter = Barter {
            payment: [0, 1],
            wanted: Clay,
        };
        world.until("barter", [barter, STAY], |atlas| {
            held(atlas, Clay).is_some()
        });
        world.until("craft", [Craft(HerbalTonic), STAY], |atlas| {
            held(atlas, HerbalTonic).is_some()
        });
        let tonic = held(&world.atlas, HerbalTonic).unwrap();
        world.step("use", [UseItem(tonic), STAY]);
        let piece = world.atlas.region([0; 2]).unwrap().market()[0];
        let listing = ListingId::of(piece).unwrap();
        let buy = Buy {
            payment: [0, 1, 2],
            listing,
        };
        world.step("buy", [buy; 2]);
        assert!(held(&world.atlas, piece.kind).is_some());
        world.meet("greet", Greet);
        world.meet("help", Help);
        world.meet("gift", |id| Gift(id, 0));
        world.step("dodge", [Dodge([1, 0]), STAY]);
        world.until("dodging", [STAY; 2], |atlas| atlas.check(0, Gather).is_ok());

        // One leaves, then both, so the first region falls dormant and wakes.
        let place = |atlas: &Atlas, actor| atlas.whereabouts(actor).unwrap().0;
        world.until("cross", [STAY, EAST], |atlas| place(atlas, 1) == [1, 0]);
        world.until("cross", [EAST, STAY], |atlas| place(atlas, 0) == [1, 0]);
        assert!(matches!(
            world.atlas.status([0; 2]),
            Some(RegionStatus::Dormant { .. })
        ));
        for _ in 0..200 {
            world.step("two regions", [STAY; 2]);
        }
        world.until("return", [WEST, STAY], |atlas| place(atlas, 0) == [0, 0]);
        world.atlas.unload_dormant();
        world.check("unload_dormant");
        for _ in 0..200 {
            world.step("two regions", [Gather, STAY]);
        }
        let bytes = world.atlas.save().unwrap();
        world.atlas = Atlas::restore(hamlet, &bytes).unwrap();
        world.check("restore");
        world.step("restored", [STAY; 2]);

        assert!(world.atlas.tick > 6 * DAY, "no midnight in the run");
        assert!(world.ticks >= 200 && world.changes >= 14);
        for name in [
            "record_npc_memory",
            "propagate_npc_gossip",
            "configure_order_book",
            "deposit_market_coins",
            "deposit_market_item",
            "sell order",
            "buy order",
        ] {
            assert!(world.seen.contains(name), "{name}");
        }
        println!("{} ticks, {} headless changes", world.ticks, world.changes);
    }

    #[test]
    fn an_over_cap_save_loads_at_the_cap_in_occupied_and_dormant_regions() {
        let mut atlas = Atlas::new(8, 1, hamlet).unwrap();
        for _ in 0..1_200 {
            if atlas.actors[0] == [1, 0] {
                break;
            }
            atlas
                .step(&[Move([crate::MM_PER_TICK as i16, 0, 0])])
                .unwrap();
        }
        assert!(matches!(
            atlas.status([0; 2]),
            Some(RegionStatus::Dormant { .. })
        ));
        // Both regions as they would be with `supplies` in every store.
        let stocked = |supplies: u16| {
            let mut save = atlas.full_snapshot();
            assert_eq!(save.regions.len(), 2);
            for (_, region) in &mut save.regions {
                region.supplies_mut().for_each(|store| *store = supplies);
            }
            serde_json::to_vec(&(digest(&save).unwrap(), &save)).unwrap()
        };
        let loaded = Atlas::restore(hamlet, &stocked(200)).unwrap();
        assert_eq!(loaded.digest().unwrap(), loaded.digest_uncached().unwrap());
        // The same bytes as a save that was at the cap all along.
        let capped = loaded.save().unwrap();
        assert_eq!(capped, stocked(crate::MAX_RESIDENT_SUPPLIES));
        let again = Atlas::restore(hamlet, &capped).unwrap();
        assert_eq!(again.save().unwrap(), capped);
        assert_eq!(again.digest().unwrap(), loaded.digest().unwrap());
    }

    #[test]
    fn canonical_save_matches_the_typed_tuple_even_after_pretty_printed_input() {
        let mut atlas = Atlas::new(42, 2, generate).unwrap();
        for _ in 0..120 {
            atlas.step(&[RegionIntent::Gather]).unwrap();
        }
        let save = atlas.full_snapshot();
        let tuple = (digest(&save).unwrap(), save);
        let canonical = serde_json::to_vec(&tuple).unwrap();
        assert_eq!(atlas.save().unwrap(), canonical);
        let pretty = serde_json::to_vec_pretty(&tuple).unwrap();
        let restored = Atlas::restore(generate, &pretty).unwrap();
        assert_eq!(restored.save().unwrap(), canonical);
        assert_eq!(restored.digest().unwrap(), tuple.0);
    }

    #[test]
    fn atlas_persists_non_empty_npc_memories_and_order_book_and_rejects_cross_region_duplicates() {
        use crate::{
            Item, ItemKind, MarketConfig, MarketParticipant, MemoryEvent, MemorySubject,
            OrderCommand, OrderOutcome, OrderReceipt,
        };

        let mut atlas = Atlas::new(8, 2, generate).unwrap();
        atlas.tick = DAY_SECONDS * u64::from(TICKS_PER_SECOND);
        let tick = atlas.tick;
        atlas.sim_mut([0, 0]).unwrap().fast_forward(tick);
        for _ in 0..crate::BUY_COST as u32 * TICKS_PER_SECOND {
            atlas.step(&[Gather]).unwrap();
        }
        let bought_item = atlas.region([0, 0]).unwrap().market()[0];
        let listing = ListingId::of(bought_item).unwrap();
        atlas
            .step(&[Buy {
                payment: [0, 1, 2],
                listing,
            }])
            .unwrap();

        // Populate non-empty npc_memories and order_book on region [0, 0].
        {
            let sim = atlas.sim_mut([0, 0]).unwrap();
            sim.configure_order_book(MarketConfig {
                fee_bps: 300,
                resident_inventory_cap: Some(8),
            })
            .unwrap();
            sim.deposit_market_coins(MarketParticipant::Actor(0), 500)
                .unwrap();
            sim.deposit_market_coins(MarketParticipant::Actor(1), 200)
                .unwrap();
            sim.deposit_market_item(MarketParticipant::Resident(0), Item::raw(ItemKind::Clay))
                .unwrap();
            let sell = sim
                .submit_order_book_command(&OrderCommand::PlaceSell {
                    owner: MarketParticipant::Resident(0),
                    item_kind: ItemKind::Clay,
                    limit_price: 40,
                    item_indices: vec![0],
                })
                .unwrap();
            assert!(matches!(
                sell,
                OrderOutcome::Placed(OrderReceipt { resting: true, .. })
            ));
            let buy = sim
                .submit_order_book_command(&OrderCommand::PlaceBuy {
                    owner: MarketParticipant::Actor(0),
                    item_kind: ItemKind::Clay,
                    limit_price: 50,
                    quantity: 1,
                })
                .unwrap();
            assert!(matches!(
                buy,
                OrderOutcome::Placed(OrderReceipt {
                    resting: false,
                    filled_qty: 1,
                    ..
                })
            ));
            // Also leave one resting buy order on the book.
            let resting_buy = sim
                .submit_order_book_command(&OrderCommand::PlaceBuy {
                    owner: MarketParticipant::Actor(1),
                    item_kind: ItemKind::Reed,
                    limit_price: 25,
                    quantity: 2,
                })
                .unwrap();
            assert!(matches!(
                resting_buy,
                OrderOutcome::Placed(OrderReceipt { resting: true, .. })
            ));
            sim.record_npc_memory(
                0,
                MemorySubject::Actor(1),
                MemoryEvent::BridgeRepair {
                    carrier: Actor::A,
                    maker: Some(Actor::B),
                },
                1_000,
            )
            .unwrap();
        }
        atlas.hash = OnceLock::new();

        // Active region Atlas save/restore round-trip preserves exact bytes, digest, and data.
        let active_digest = atlas.digest().unwrap();
        let active_bytes = atlas.save().unwrap();
        let active_str = std::str::from_utf8(&active_bytes).unwrap();
        assert!(active_str.contains("npc_memories"));
        assert!(active_str.contains("order_book"));
        let active_restored = Atlas::restore(generate, &active_bytes).unwrap();
        assert_eq!(active_restored.digest().unwrap(), active_digest);
        assert_eq!(active_restored.save().unwrap(), active_bytes);
        assert_eq!(
            active_restored
                .region([0, 0])
                .unwrap()
                .npc_memories()
                .ring(0)
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            active_restored
                .region([0, 0])
                .unwrap()
                .order_book()
                .open_order_count(),
            1
        );

        // Walk both actors east into [1, 0] so [0, 0] becomes dormant, then round-trip
        // through RegionDelta::into_owned / RefOrBox / Simulation::rebuild.
        for _ in 0..3000 {
            if atlas.whereabouts(0).unwrap().0 == [1, 0]
                && atlas.whereabouts(1).unwrap().0 == [1, 0]
            {
                break;
            }
            atlas
                .step(&[Move([crate::MM_PER_TICK as i16, 0, 0]); 2])
                .unwrap();
        }
        assert!(matches!(
            atlas.status([0, 0]),
            Some(RegionStatus::Dormant { .. })
        ));
        let dormant_digest = atlas.digest().unwrap();
        let dormant_bytes = atlas.save().unwrap();
        let dormant_restored = Atlas::restore(generate, &dormant_bytes).unwrap();
        assert_eq!(dormant_restored.digest().unwrap(), dormant_digest);
        assert_eq!(dormant_restored.save().unwrap(), dormant_bytes);

        // Cross-region duplicate check: injecting actor 0's carried resident piece into
        // [0, 0]'s dormant order_book must be rejected by Atlas::restore.
        let mut save = atlas.full_snapshot();
        let mut forged_book = save.regions[0]
            .1
            .order_book
            .as_deref()
            .expect("non-empty order book")
            .clone();
        forged_book
            .deposit_item(MarketParticipant::Actor(1), bought_item)
            .unwrap();
        save.regions[0].1.order_book =
            Some(crate::simulation::RefOrBox::Owned(Box::new(forged_book)));
        let forged_bytes = serde_json::to_vec(&(digest(&save).unwrap(), &save)).unwrap();
        assert_eq!(
            Atlas::restore(generate, &forged_bytes).err(),
            Some("Duplicate resident piece")
        );
    }
}
