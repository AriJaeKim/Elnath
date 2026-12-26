//! Wilds seam: deterministic region ecology, wildlife spawner, and mover.
//!
//! Gated behind Class B (`living_rev >= 1`): at `living_rev == 0`, zero
//! wildlife is spawned, zero ecology state is created, and saves remain
//! byte-identical (`0 B` overhead).
//!
//! Note: `WildlifeState::Charge` steers toward the committed threat via
//! `Terrain::walk` (never entering water, walls, or sanctuary) and applies
//! **no damage** in Slice 2B (damage resolution depends on Slice 2A's melee
//! combat resolver).
use super::{sanctuary::Sanctuary, *};
use crate::RegionId;
use crate::ecology::{BiomeKind, HarvestPressure, RegionEcology};
use crate::pve::{
    MAX_PACK_SIZE, PerceivedThreat, PerceptionWindow, WildSpecies, WildlifeInstance,
    WildlifeMember, WildlifePack, WildlifeProfile, WildlifeSnapshot, WildlifeState,
};
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

/// Maximum tracked wildlife creatures per region.
pub const MAX_WILDS_CREATURES: usize = MAX_PACK_SIZE;
/// Flora harvest pressure added per completed `RegionIntent::Gather` at `living_rev >= 1`
/// (250 bp == 2.5% daily extraction). Does not reduce gather yield.
pub const GATHER_FLORA_PRESSURE_BP: u16 = 250;
/// Baseline perceived threat level of a player actor (`0..=10_000` bp).
const PLAYER_THREAT_LEVEL: u16 = 5_000;
/// Margin kept from region outer walls when deriving wildlife home/refuge points (1.0 m).
const WILDLIFE_EDGE_MARGIN_MM: i32 = 1_000;
/// Minimum horizontal spacing between spawned wildlife home sites in one region (4.0 m).
const MIN_SPAWN_SPACING_MM: i64 = 4_000;
/// Minimum horizontal distance from a creature's home to its derived refuge (3.0 m).
const MIN_REFUGE_DIST_MM: i64 = 3_000;
/// Maximum horizontal distance from a creature's home to its derived refuge (8.0 m).
const MAX_REFUGE_DIST_MM: i64 = 8_000;
/// A step ending this close to its goal lands on it exactly.
const ARRIVED_MM: i64 = 3;
/// Spacing of the [`HomePaths`] lattice, its diagonal, and its reach from home in cells (16 m).
const PATH_CELL_MM: i32 = 500;
const PATH_DIAGONAL_MM: u32 = 707;
const PATH_REACH: i32 = 32;
/// Farthest apart two samples of a straight walk may be.
const PATH_SAMPLE_MM: i128 = 250;
/// Maximum valid region horizontal coordinate (matches `terrain::MAX_EXTENT_MM`).
const MAX_COORD_MM: i32 = 1_000_000;
/// Number of line-of-travel dry/non-sanctuary samples checked when scoring a refuge.
const REFUGE_PATH_SAMPLES: i32 = 6;
/// Fixed thread-local memoization slots for pure region spawn tables.
const SPAWN_CACHE_SLOTS: usize = 4;

const MIX_HOME_X: u64 = 0x9E37_79B9_7F4A_7C15;
const MIX_HOME_Z: u64 = 0xBF58_476D_1CE4_E5B9;
const MIX_REFUGE_DIR: u64 = 0x94D0_49BB_1331_11EB;
const MIX_REFUGE_DIST: u64 = 0xD1B5_4A32_D192_ED03;

/// Persistent wilds state for one region (omitted when empty).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wilds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ecology: Option<RegionEcology>,
    #[serde(default, skip_serializing_if = "HarvestPressure::is_zero")]
    pub pressure_today: HarvestPressure,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub moved: BTreeMap<u32, [i32; 2]>,
    #[serde(default, skip_serializing_if = "WildlifeSnapshot::is_empty")]
    pub states: WildlifeSnapshot,
}

impl Wilds {
    pub fn is_empty(&self) -> bool {
        self.ecology.is_none()
            && self.pressure_today.is_zero()
            && self.moved.is_empty()
            && self.states.is_empty()
    }

    pub fn valid(&self, actors: usize, day: u64) -> bool {
        if self
            .ecology
            .is_some_and(|e| !e.within_bounds() || u64::from(e.last_updated_day) > day)
        {
            return false;
        }
        if !self.pressure_today.within_bounds() {
            return false;
        }
        if self.moved.len() > MAX_WILDS_CREATURES {
            return false;
        }
        if !self.moved.iter().all(|(&id, &[x, z])| {
            (id as usize) < MAX_WILDS_CREATURES
                && (0..=MAX_COORD_MM).contains(&x)
                && (0..=MAX_COORD_MM).contains(&z)
        }) {
            return false;
        }
        if self.states.active_deltas.len() > MAX_WILDS_CREATURES {
            return false;
        }
        self.states.active_deltas.iter().all(|(&id, delta)| {
            (id as usize) < MAX_WILDS_CREATURES
                && !delta.is_default()
                && delta.validate().is_ok()
                && delta.target_actor.is_none_or(|a| (a as usize) < actors)
        })
    }
}

/// Postcard-safe wildlife summary entry for [`WildsView`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WildlifeView {
    pub slot: u8,
    pub state: WildlifeState,
    pub threat_level: u16,
    pub target_actor: Option<u32>,
    pub alarm_active: bool,
}

/// Public wilds board summary for Wave 1 `N0` protocol wiring.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WildsView {
    pub ecology: Option<RegionEcology>,
    pub wildlife: Vec<WildlifeView>,
}

/// Pure, derived spawn definition for one wildlife member (never persisted).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WildlifeHome {
    id: u32,
    species: WildSpecies,
    home_xz: [i32; 2],
    refuge_xz: [i32; 2],
    resource_value_bp: u16,
    profile: WildlifeProfile,
}

#[derive(Clone, Copy, Debug)]
struct SpawnTable {
    entries: [Option<WildlifeHome>; MAX_WILDS_CREATURES],
    len: usize,
}

impl SpawnTable {
    const fn empty() -> Self {
        Self {
            entries: [None; MAX_WILDS_CREATURES],
            len: 0,
        }
    }

    fn push(&mut self, home: WildlifeHome) {
        if self.len < MAX_WILDS_CREATURES {
            self.entries[self.len] = Some(home);
            self.len += 1;
        }
    }

    fn iter(&self) -> impl Iterator<Item = WildlifeHome> + '_ {
        self.entries[..self.len].iter().flatten().copied()
    }
}

struct SpawnCache {
    slots: [Option<(String, SpawnTable)>; SPAWN_CACHE_SLOTS],
    next_evict: usize,
}

impl SpawnCache {
    const fn new() -> Self {
        Self {
            slots: [None, None, None, None],
            next_evict: 0,
        }
    }

    fn get(&self, region_hash: &str) -> Option<SpawnTable> {
        self.slots
            .iter()
            .flatten()
            .find(|(hash, _)| hash == region_hash)
            .map(|(_, table)| *table)
    }

    fn insert(&mut self, region_hash: &str, table: SpawnTable) {
        let slot = self.next_evict % SPAWN_CACHE_SLOTS;
        self.next_evict = self.next_evict.wrapping_add(1);
        self.slots[slot] = Some((region_hash.to_owned(), table));
    }
}

thread_local! {
    static SPAWN_CACHE: RefCell<SpawnCache> = const { RefCell::new(SpawnCache::new()) };
}

/// SplitMix64 hash over `(region.seed, region.x, region.z, index, domain_mix)`.
const fn hash_slot(region: RegionId, index: u32, domain_mix: u64) -> u64 {
    let mut z = region.seed
        ^ (region.x as u32 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (region.z as u32 as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ (index as u64 + 1).wrapping_mul(0x94D0_49BB_1331_11EB)
        ^ domain_mix;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

const fn species_for(biome: BiomeKind, index: usize) -> (WildSpecies, u16, WildlifeProfile) {
    // Slot 0 is always skittish prey and slot 1 is territorial so every
    // inhabited wilds region exhibits both flee and warning/charge ethology.
    let base = WildlifeProfile {
        defensive_resource_bp: crate::pve::DEFAULT_DEFENSIVE_RESOURCE_BP,
        overwhelm_threat_level: crate::pve::DEFAULT_OVERWHELM_THREAT_LEVEL,
        alarm_radius_mm: crate::pve::DEFAULT_ALARM_RADIUS_MM,
        calm_hysteresis_mm: crate::pve::DEFAULT_CALM_HYSTERESIS_MM,
        charge_trigger_mm: crate::pve::DEFAULT_CHARGE_TRIGGER_MM,
        alert_to_warning_ticks: crate::pve::ALERT_TO_WARNING_TICKS,
        warning_telegraph_ticks: crate::pve::WARNING_TELEGRAPH_TICKS,
        charge_duration_ticks: crate::pve::CHARGE_DURATION_TICKS,
        recover_duration_ticks: crate::pve::RECOVER_DURATION_TICKS,
        flee_cooldown_ticks: crate::pve::FLEE_COOLDOWN_TICKS,
        calm_decay_ticks: crate::pve::CALM_DECAY_TICKS,
        flee_speed_mm_per_tick: crate::pve::DEFAULT_FLEE_SPEED_MM_PER_TICK,
        charge_speed_mm_per_tick: crate::pve::DEFAULT_CHARGE_SPEED_MM_PER_TICK,
        recover_speed_mm_per_tick: crate::pve::DEFAULT_RECOVER_SPEED_MM_PER_TICK,
    };
    let territorial = matches!(index, 1 | 4 | 7);
    match (biome, territorial) {
        (BiomeKind::MeadowValley, false) => (
            if index.is_multiple_of(2) {
                WildSpecies::Deer
            } else {
                WildSpecies::Hare
            },
            2_000,
            WildlifeProfile {
                flee_speed_mm_per_tick: 64,
                recover_speed_mm_per_tick: 36,
                ..base
            },
        ),
        (BiomeKind::MeadowValley, true) => (
            WildSpecies::Boar,
            7_200,
            WildlifeProfile {
                flee_speed_mm_per_tick: 54,
                charge_speed_mm_per_tick: 70,
                recover_speed_mm_per_tick: 34,
                ..base
            },
        ),
        (BiomeKind::HighlandPine, false) => (
            WildSpecies::Deer,
            2_400,
            WildlifeProfile {
                flee_speed_mm_per_tick: 62,
                recover_speed_mm_per_tick: 36,
                ..base
            },
        ),
        (BiomeKind::HighlandPine, true) => (
            if index == 1 {
                WildSpecies::Stag
            } else {
                WildSpecies::Wolf
            },
            7_500,
            WildlifeProfile {
                flee_speed_mm_per_tick: 58,
                charge_speed_mm_per_tick: 72,
                recover_speed_mm_per_tick: 38,
                ..base
            },
        ),
        (BiomeKind::RiversideStone, false) => (
            if index.is_multiple_of(2) {
                WildSpecies::Heron
            } else {
                WildSpecies::Hare
            },
            1_800,
            WildlifeProfile {
                flee_speed_mm_per_tick: 66,
                recover_speed_mm_per_tick: 35,
                ..base
            },
        ),
        (BiomeKind::RiversideStone, true) => (
            WildSpecies::Boar,
            7_000,
            WildlifeProfile {
                flee_speed_mm_per_tick: 54,
                charge_speed_mm_per_tick: 68,
                recover_speed_mm_per_tick: 34,
                ..base
            },
        ),
        (BiomeKind::CoastalMist, false) => (
            WildSpecies::Heron,
            2_200,
            WildlifeProfile {
                flee_speed_mm_per_tick: 65,
                recover_speed_mm_per_tick: 36,
                ..base
            },
        ),
        (BiomeKind::CoastalMist, true) => (
            WildSpecies::Stag,
            7_000,
            WildlifeProfile {
                flee_speed_mm_per_tick: 56,
                charge_speed_mm_per_tick: 70,
                recover_speed_mm_per_tick: 36,
                ..base
            },
        ),
    }
}

fn dist_sq_xz(a: [i32; 2], b: [i32; 2]) -> i128 {
    let dx = i128::from(a[0]) - i128::from(b[0]);
    let dz = i128::from(a[1]) - i128::from(b[1]);
    dx * dx + dz * dz
}

/// Whether a creature may spawn or shelter at `pt`: standable ground with a
/// walker's full clearance from walls.
fn valid_wildlife_spot(
    pt: [i32; 2],
    terrain: &Terrain,
    shore: &Shore,
    sanctuary: &Sanctuary,
) -> bool {
    terrain.obstacles.open(pt, i64::from(CLEARANCE_MM)) && can_stand(pt, terrain, shore, sanctuary)
}

/// Whether a creature may be at `pt`: dry, outside sanctuary, on valid ground
/// and not embedded in a wall. Movement and position hydration share this, so
/// every position a step produces is one the next tick accepts.
fn can_stand(pt: [i32; 2], terrain: &Terrain, shore: &Shore, sanctuary: &Sanctuary) -> bool {
    !shore.submerged(pt)
        && !sanctuary.contains(pt)
        && terrain.obstacles.open(pt, EMBEDDED_MM)
        && terrain
            .spawn(PositionMm([pt[0], 0, pt[1]]))
            .is_ok_and(|body| terrain.valid(body))
}

fn segment_clear_for_wildlife(
    a: [i32; 2],
    b: [i32; 2],
    terrain: &Terrain,
    shore: &Shore,
    sanctuary: &Sanctuary,
) -> bool {
    if !terrain.obstacles.clear(a, b) {
        return false;
    }
    for step in 1..REFUGE_PATH_SAMPLES {
        let x = a[0]
            + ((i64::from(b[0] - a[0]) * i64::from(step)) / i64::from(REFUGE_PATH_SAMPLES)) as i32;
        let z = a[1]
            + ((i64::from(b[1] - a[1]) * i64::from(step)) / i64::from(REFUGE_PATH_SAMPLES)) as i32;
        if shore.submerged([x, z]) || sanctuary.contains([x, z]) {
            return false;
        }
    }
    true
}

/// Eight unit-ish integer directions (scaled by 1_000) for refuge offsets.
const REFUGE_DIRS: [[i32; 2]; 8] = [
    [1_000, 0],
    [707, 707],
    [0, 1_000],
    [-707, 707],
    [-1_000, 0],
    [-707, -707],
    [0, -1_000],
    [707, -707],
];

fn compute_spawn_table(
    region: RegionId,
    terrain: &Terrain,
    shore: &Shore,
    sanctuary: &Sanctuary,
) -> SpawnTable {
    let biome = elnath_worldgen::classify_biome(region.seed, region.x, region.z);
    let width = terrain.width_mm;
    let margin = WILDLIFE_EDGE_MARGIN_MM.min((width / 4).max(EDGE_MARGIN_MM));
    if width <= 2 * margin {
        return SpawnTable::empty();
    }
    let span = (width - 2 * margin) as u64;
    let min_spacing_sq = i128::from(MIN_SPAWN_SPACING_MM) * i128::from(MIN_SPAWN_SPACING_MM);
    let min_refuge_sq = i128::from(MIN_REFUGE_DIST_MM) * i128::from(MIN_REFUGE_DIST_MM);

    let mut table = SpawnTable::empty();
    for index in 0..MAX_WILDS_CREATURES {
        let idx = index as u32;
        let cand_x = margin + (hash_slot(region, idx, MIX_HOME_X) % span) as i32;
        let cand_z = margin + (hash_slot(region, idx, MIX_HOME_Z) % span) as i32;

        let Some(home_xz) = shore.dry_near([cand_x, cand_z], margin).find(|&pt| {
            valid_wildlife_spot(pt, terrain, shore, sanctuary)
                && table
                    .iter()
                    .all(|other| dist_sq_xz(pt, other.home_xz) >= min_spacing_sq)
        }) else {
            continue;
        };

        let dir =
            REFUGE_DIRS[(hash_slot(region, idx, MIX_REFUGE_DIR) as usize) % REFUGE_DIRS.len()];
        let dist_span = (MAX_REFUGE_DIST_MM - MIN_REFUGE_DIST_MM + 1) as u64;
        let dist_mm =
            MIN_REFUGE_DIST_MM + (hash_slot(region, idx, MIX_REFUGE_DIST) % dist_span) as i64;
        let target_x = (i64::from(home_xz[0]) + (i64::from(dir[0]) * dist_mm) / 1_000)
            .clamp(i64::from(margin), i64::from(width - margin)) as i32;
        let target_z = (i64::from(home_xz[1]) + (i64::from(dir[1]) * dist_mm) / 1_000)
            .clamp(i64::from(margin), i64::from(width - margin)) as i32;

        // Prefer a refuge whose straight path from home stays dry and clear of
        // sanctuary and walls; fall back to any valid dry non-sanctuary refuge.
        let mut fallback_refuge: Option<[i32; 2]> = None;
        let mut clear_refuge: Option<[i32; 2]> = None;
        for pt in shore.dry_near([target_x, target_z], margin) {
            if dist_sq_xz(pt, home_xz) < min_refuge_sq
                || !valid_wildlife_spot(pt, terrain, shore, sanctuary)
            {
                continue;
            }
            if fallback_refuge.is_none() {
                fallback_refuge = Some(pt);
            }
            if segment_clear_for_wildlife(home_xz, pt, terrain, shore, sanctuary) {
                clear_refuge = Some(pt);
                break;
            }
        }
        let refuge_xz = clear_refuge.or(fallback_refuge).unwrap_or(home_xz);
        let (species, resource_value_bp, profile) = species_for(biome, index);
        table.push(WildlifeHome {
            id: idx,
            species,
            home_xz,
            refuge_xz,
            resource_value_bp,
            profile,
        });
    }
    table
}

/// Pure, memoized lookup of the region's deterministic spawn table.
fn spawn_table(
    region: RegionId,
    region_hash: &str,
    terrain: &Terrain,
    shore: &Shore,
    sanctuary: &Sanctuary,
) -> SpawnTable {
    if let Some(cached) = SPAWN_CACHE.with(|cache| cache.borrow().get(region_hash)) {
        return cached;
    }
    let table = compute_spawn_table(region, terrain, shore, sanctuary);
    SPAWN_CACHE.with(|cache| cache.borrow_mut().insert(region_hash, table));
    table
}

/// Resolves a creature's current XZ position from `moved`, falling back to `home_xz`
/// if absent or not valid dry non-sanctuary ground.
fn current_xz(
    home: WildlifeHome,
    wilds: &Wilds,
    terrain: &Terrain,
    shore: &Shore,
    sanctuary: &Sanctuary,
) -> [i32; 2] {
    match wilds.moved.get(&home.id).copied() {
        Some(pos) if can_stand(pos, terrain, shore, sanctuary) => pos,
        _ => home.home_xz,
    }
}

/// Whether the straight walk from `a` to `b` stays dry, outside sanctuary and
/// clear of walls, sampled every [`PATH_SAMPLE_MM`].
fn open_walk(
    a: [i32; 2],
    b: [i32; 2],
    terrain: &Terrain,
    shore: &Shore,
    sanctuary: &Sanctuary,
) -> bool {
    let samples = dist_sq_xz(a, b).isqrt() / PATH_SAMPLE_MM + 1;
    terrain.obstacles.clear(a, b)
        && (1..=samples).all(|i| {
            let at = [0, 1].map(|k| a[k] + (i128::from(b[k] - a[k]) * i / samples) as i32);
            !shore.submerged(at) && !sanctuary.contains(at)
        })
}

/// Walking distance home from every lattice point around one creature's home.
/// Depends only on the region and the home, so it is never saved, and dropping
/// it at any tick changes nothing.
pub(super) struct HomePaths {
    home: [i32; 2],
    /// `u32::MAX` where there is no way home inside the lattice.
    cost_mm: Vec<u32>,
}

impl HomePaths {
    fn new(home: [i32; 2], terrain: &Terrain, shore: &Shore, sanctuary: &Sanctuary) -> Self {
        let side = (2 * PATH_REACH + 1) as usize;
        let mut paths = Self {
            home,
            cost_mm: vec![u32::MAX; side * side],
        };
        let mut open = BinaryHeap::from([Reverse((0u32, [0i32; 2]))]);
        if let Some(start) = paths.slot([0; 2]) {
            paths.cost_mm[start] = 0;
        }
        while let Some(Reverse((cost, node))) = open.pop() {
            if paths.cost(node).is_none_or(|best| best < cost) {
                continue;
            }
            for dir in REFUGE_DIRS {
                let next = [0, 1].map(|k| node[k] + dir[k].signum());
                let Some(slot) = paths.slot(next) else {
                    continue;
                };
                let diagonal = dir[0] != 0 && dir[1] != 0;
                let next_cost = cost
                    + if diagonal {
                        PATH_DIAGONAL_MM
                    } else {
                        PATH_CELL_MM as u32
                    };
                if next_cost < paths.cost_mm[slot]
                    && open_walk(paths.at(node), paths.at(next), terrain, shore, sanctuary)
                {
                    paths.cost_mm[slot] = next_cost;
                    open.push(Reverse((next_cost, next)));
                }
            }
        }
        paths
    }

    fn slot(&self, node: [i32; 2]) -> Option<usize> {
        let [x, z] = node.map(|v| v + PATH_REACH);
        let inside = 0..=2 * PATH_REACH;
        (inside.contains(&x) && inside.contains(&z))
            .then_some((z * (2 * PATH_REACH + 1) + x) as usize)
    }

    fn cost(&self, node: [i32; 2]) -> Option<u32> {
        Some(self.cost_mm[self.slot(node)?]).filter(|&cost| cost != u32::MAX)
    }

    fn at(&self, node: [i32; 2]) -> [i32; 2] {
        [0, 1].map(|k| self.home[k] + node[k] * PATH_CELL_MM)
    }

    /// The nearby lattice point on the shortest way home from `pos`.
    fn next(
        &self,
        pos: [i32; 2],
        terrain: &Terrain,
        shore: &Shore,
        sanctuary: &Sanctuary,
    ) -> Option<[i32; 2]> {
        let centre = [0, 1].map(|k| (pos[k] - self.home[k]).div_euclid(PATH_CELL_MM));
        let near = (-1..=2).flat_map(|z| (-1..=2).map(move |x| [centre[0] + x, centre[1] + z]));
        near.filter_map(|node| {
            let at = self.at(node);
            let leg = dist_sq_xz(pos, at).isqrt();
            Some((leg + i128::from(self.cost(node)?), at))
        })
        .filter(|&(_, at)| at != pos && open_walk(pos, at, terrain, shore, sanctuary))
        .min()
        .map(|(_, at)| at)
    }
}

/// Where a creature at `pos_xz` heads next on its way home: straight there when
/// the way is open, else around whatever water or sanctuary lies between.
/// `paths` is filled the first time a creature needs a way around.
fn homeward(
    pos_xz: [i32; 2],
    home_xz: [i32; 2],
    terrain: &Terrain,
    shore: &Shore,
    sanctuary: &Sanctuary,
    paths: &mut Option<HomePaths>,
) -> [i32; 2] {
    if pos_xz == home_xz || open_walk(pos_xz, home_xz, terrain, shore, sanctuary) {
        return home_xz;
    }
    paths
        .get_or_insert_with(|| HomePaths::new(home_xz, terrain, shore, sanctuary))
        .next(pos_xz, terrain, shore, sanctuary)
        .unwrap_or(home_xz)
}

/// Advances one wildlife member strictly through `terrain.walk` at its
/// per-profile integer speed without ever entering water, walls, or sanctuary.
fn step_member(
    pos_xz: [i32; 2],
    target_xz: [i32; 2],
    speed_mm: i16,
    terrain: &Terrain,
    shore: &Shore,
    sanctuary: &Sanctuary,
) -> [i32; 2] {
    if speed_mm <= 0 || pos_xz == target_xz {
        return pos_xz;
    }
    let Ok(base_body) = terrain.spawn(PositionMm([pos_xz[0], 0, pos_xz[1]])) else {
        return pos_xz;
    };
    let mut wp = terrain.obstacles.waypoint(pos_xz, target_xz);
    if wp == pos_xz {
        wp = target_xz;
    }
    let vx = i64::from(wp[0]) - i64::from(pos_xz[0]);
    let vz = i64::from(wp[1]) - i64::from(pos_xz[1]);
    let dist = (vx * vx + vz * vz).isqrt();
    if dist == 0 {
        return pos_xz;
    }
    // Terrain rounding can cut the last step short and leave a creature hopping
    // around its goal, so the last few millimetres are taken as arrived.
    if dist <= ARRIVED_MM && can_stand(wp, terrain, shore, sanctuary) {
        return wp;
    }
    let max_step = i64::from(speed_mm.clamp(1, MM_PER_TICK as i16));
    let (dx, dz) = if dist <= max_step {
        (vx as i16, vz as i16)
    } else {
        let mut sx = ((vx * max_step) / dist) as i16;
        let mut sz = ((vz * max_step) / dist) as i16;
        if sx == 0 && sz == 0 {
            sx = vx.signum() as i16;
            sz = vz.signum() as i16;
        }
        (sx, sz)
    };

    // Pure-integer candidate directions: straight, +/-37 deg (3-4-5 triangle),
    // and +/-90 deg tangents to skirt water banks, walls, and sanctuary edges.
    let dx32 = i32::from(dx);
    let dz32 = i32::from(dz);
    let candidates = [
        [dx, dz],
        [
            ((4 * dx32 - 3 * dz32) / 5) as i16,
            ((3 * dx32 + 4 * dz32) / 5) as i16,
        ],
        [
            ((4 * dx32 + 3 * dz32) / 5) as i16,
            ((-3 * dx32 + 4 * dz32) / 5) as i16,
        ],
        [-dz, dx],
        [dz, -dx],
    ];

    let cur_dist_sq = dist_sq_xz(pos_xz, wp);
    let mut best: Option<(i128, [i32; 2])> = None;
    for (idx, [cdx, cdz]) in candidates.into_iter().enumerate() {
        if cdx == 0 && cdz == 0 {
            continue;
        }
        let mut body = base_body;
        terrain.walk(&mut body, [cdx, 0, cdz]);
        let next_xz = [body.position.0[0], body.position.0[2]];
        if next_xz == pos_xz || !can_stand(next_xz, terrain, shore, sanctuary) {
            continue;
        }
        let next_dist_sq = dist_sq_xz(next_xz, wp);
        // Take the straight path immediately if safe and making progress.
        if idx == 0 && next_dist_sq < cur_dist_sq {
            return next_xz;
        }
        if best.is_none_or(|(best_dist, _)| next_dist_sq < best_dist) {
            best = Some((next_dist_sq, next_xz));
        }
    }
    best.map_or(pos_xz, |(_, next_xz)| next_xz)
}

/// Record flora harvest pressure on a completed player `Gather` at `living_rev >= 1`.
/// Never reduces gather yield.
pub(super) fn record_gather(living: &mut LivingRegion, encoded: &mut Fragment) {
    if living.rev == 0 {
        return;
    }
    let before = living.wilds.pressure_today;
    living
        .wilds
        .pressure_today
        .add_flora_bp(GATHER_FLORA_PRESSURE_BP);
    if living.wilds.pressure_today != before {
        encoded.clear();
    }
}

/// Per-tick wildlife perception and movement hook (after actor loop, before residents).
///
/// Strictly gated on `living.rev >= 1`: at `living_rev == 0`, returns immediately
/// without spawning wildlife or touching state (`0 B` overhead).
#[allow(clippy::too_many_arguments)]
pub(super) fn tick(
    living: &mut LivingRegion,
    actors: &[Body],
    terrain: &Terrain,
    shore: &Shore,
    sanctuary: &Sanctuary,
    paths: &mut [Option<HomePaths>; MAX_WILDS_CREATURES],
    region: RegionId,
    region_hash: &str,
    encoded: &mut Fragment,
    _tick: u64,
) {
    if living.rev == 0 {
        return;
    }
    let table = spawn_table(region, region_hash, terrain, shore, sanctuary);
    if table.len == 0 {
        return;
    }

    let mut pack = WildlifePack::new();
    let mut positions = [[0i32; 2]; MAX_WILDS_CREATURES];
    for (slot, home) in table.iter().enumerate() {
        let pos = current_xz(home, &living.wilds, terrain, shore, sanctuary);
        positions[slot] = pos;
        let mut member = WildlifeMember::new(
            home.id,
            [i64::from(pos[0]), i64::from(pos[1])],
            [i64::from(home.refuge_xz[0]), i64::from(home.refuge_xz[1])],
            home.resource_value_bp,
            home.profile,
        );
        if let Some(&delta) = living.wilds.states.active_deltas.get(&home.id)
            && delta.validate_for_member(&member).is_ok()
        {
            member.delta = delta;
        }
        pack.push(member);
    }

    // Each member perceives the actors nearest to it. Actors away in another
    // region are parked at the spawn, which is always sanctuary ground, so
    // they never take a slot.
    let mut perceptions = [PerceptionWindow::new(); MAX_WILDS_CREATURES];
    for (actor_idx, body) in actors.iter().enumerate() {
        let pos = xz(body.position);
        let threat = PerceivedThreat {
            actor_id: actor_idx as u32,
            pos_mm: [i64::from(pos[0]), i64::from(pos[1])],
            threat_level: PLAYER_THREAT_LEVEL,
            in_sanctuary: sanctuary.contains(pos),
        };
        for (slot, window) in perceptions.iter_mut().enumerate() {
            if let Some(member) = pack.member(slot) {
                member.perceive(window, threat);
            }
        }
    }

    // Two-pass ethological perception & bounded pack alarm propagation (zero heap).
    pack.step_each(&perceptions);

    let mut changed = false;
    for (slot, home) in table.iter().enumerate() {
        let Some(member) = pack.member_mut(slot) else {
            continue;
        };
        let pos = positions[slot];
        let speed = match member.delta.state {
            // A calm creature away from home walks back at its recovery pace.
            WildlifeState::Calm => member.profile.recover_speed_mm_per_tick,
            state => member.profile.speed_mm_per_tick(state),
        };
        let target = match member.delta.state {
            WildlifeState::Flee => Some(home.refuge_xz),
            // Charge moves toward the committed threat (never into sanctuary)
            // and applies no damage here (Slice 2A owns combat damage).
            WildlifeState::Charge => member
                .delta
                .target_actor
                .and_then(|id| actors.get(id as usize))
                .map(|body| xz(body.position)),
            WildlifeState::Recover | WildlifeState::Calm => Some(homeward(
                pos,
                home.home_xz,
                terrain,
                shore,
                sanctuary,
                &mut paths[slot],
            )),
            WildlifeState::Alert | WildlifeState::Warning => None,
        };
        let next_xz = match target {
            Some(goal) if speed > 0 => step_member(pos, goal, speed, terrain, shore, sanctuary),
            _ => pos,
        };

        // Persist ONLY moved positions (entries equal to home_xz are pruned).
        if next_xz == home.home_xz {
            if living.wilds.moved.remove(&home.id).is_some() {
                changed = true;
            }
        } else if living.wilds.moved.get(&home.id).copied() != Some(next_xz) {
            living.wilds.moved.insert(home.id, next_xz);
            changed = true;
        }

        // Persist ONLY non-calm state deltas (Calm pack persists 0 B).
        if member.delta.is_default() {
            if living.wilds.states.active_deltas.remove(&home.id).is_some() {
                changed = true;
            }
        } else if living.wilds.states.active_deltas.get(&home.id).copied() != Some(member.delta) {
            living
                .wilds
                .states
                .active_deltas
                .insert(home.id, member.delta);
            changed = true;
        }
    }

    if changed {
        encoded.clear();
    }
}

/// Legacy single-day midnight seam stub kept for `living.rs` compatibility.
/// Actual ecology catch-up runs via [`midnight_days`] with region biome and rev context.
pub(super) fn midnight(_wilds: &mut Wilds, _day: u64) -> bool {
    false
}

/// Advance region ecology across `elapsed_days` midnight boundaries at `living_rev >= 1`.
///
/// - At `living_rev == 0`, does nothing (`0 B`).
/// - Leaves `ecology` as `None` until the first midnight with non-zero `pressure_today`.
/// - When `pressure_today` is non-zero, consumes it on the first midnight (initializing
///   from `RegionEcology::at_carrying_capacity(biome, day - 1)` if `None`), clears
///   `pressure_today`, and advances any remaining dormant days in a single O(1) call to
///   `RegionEcology::advance_days`, matching single-day stepping bit-for-bit.
pub(super) fn midnight_days(
    living: &mut LivingRegion,
    region: RegionId,
    end_day: u64,
    elapsed_days: u64,
    encoded: &mut Fragment,
) {
    if living.rev == 0 || elapsed_days == 0 {
        return;
    }
    let pressure = living.wilds.pressure_today;
    if living.wilds.ecology.is_none() && pressure.is_zero() {
        return;
    }
    let biome = elnath_worldgen::classify_biome(region.seed, region.x, region.z);
    let first_midnight_day = end_day.saturating_sub(elapsed_days.saturating_sub(1));
    let mut eco = living.wilds.ecology.unwrap_or_else(|| {
        let init_day = first_midnight_day
            .saturating_sub(1)
            .min(u64::from(u32::MAX)) as u32;
        RegionEcology::at_carrying_capacity(biome, init_day)
    });

    let mut rem = elapsed_days;
    if !pressure.is_zero() {
        eco.advance_days(1, biome, pressure);
        living.wilds.pressure_today = HarvestPressure::default();
        rem = rem.saturating_sub(1);
    }
    while rem > 0 {
        let chunk = rem.min(u64::from(u32::MAX)) as u32;
        eco.advance_days(chunk, biome, HarvestPressure::default());
        rem -= u64::from(chunk);
    }

    living.wilds.ecology = Some(eco);
    encoded.clear();
}

pub fn view(wilds: &Wilds) -> WildsView {
    WildsView {
        ecology: wilds.ecology,
        wildlife: wilds
            .states
            .active_deltas
            .iter()
            .map(|(&id, delta)| WildlifeView {
                slot: id as u8,
                state: delta.state,
                threat_level: delta.threat_level,
                target_actor: delta.target_actor,
                alarm_active: delta.alarm_active,
            })
            .collect(),
    }
}

impl Simulation {
    /// Deterministic biome archetype for this region.
    pub fn wilds_biome(&self) -> BiomeKind {
        elnath_worldgen::classify_biome(self.region.seed, self.region.x, self.region.z)
    }

    /// Persisted region ecology state (`None` at `living_rev == 0` and before
    /// the first midnight with non-zero harvest pressure).
    pub fn wilds_ecology(&self) -> Option<RegionEcology> {
        if self.state.living.rev == 0 {
            None
        } else {
            self.state.living.wilds.ecology
        }
    }

    /// Read-only effective region ecology for HUD/bioindicators: returns `None`
    /// at `living_rev == 0`, otherwise persisted ecology or undisturbed carrying
    /// capacity for the region's biome and current day.
    pub fn wilds_effective_ecology(&self) -> Option<RegionEcology> {
        if self.state.living.rev == 0 {
            return None;
        }
        Some(self.state.living.wilds.ecology.unwrap_or_else(|| {
            RegionEcology::at_carrying_capacity(
                self.wilds_biome(),
                self.state.clock.day.min(u64::from(u32::MAX)) as u32,
            )
        }))
    }

    /// Read-only hydrated wildlife pack for this region. Empty at `living_rev == 0`.
    pub fn wilds_pack(&self) -> WildlifePack {
        let mut pack = WildlifePack::new();
        if self.state.living.rev == 0 {
            return pack;
        }
        let table = spawn_table(
            self.region,
            &self.state.region_hash,
            &self.terrain,
            &self.shore,
            &self.sanctuary,
        );
        for home in table.iter() {
            let pos = current_xz(
                home,
                &self.state.living.wilds,
                &self.terrain,
                &self.shore,
                &self.sanctuary,
            );
            let mut member = WildlifeMember::new(
                home.id,
                [i64::from(pos[0]), i64::from(pos[1])],
                [i64::from(home.refuge_xz[0]), i64::from(home.refuge_xz[1])],
                home.resource_value_bp,
                home.profile,
            );
            if let Some(&delta) = self.state.living.wilds.states.active_deltas.get(&home.id)
                && delta.validate_for_member(&member).is_ok()
            {
                member.delta = delta;
            }
            pack.push(member);
        }
        pack
    }

    /// Read-only grounded wildlife instances for solo presentation and tests.
    /// Always empty at `living_rev == 0`.
    pub fn wilds_creatures(&self) -> Vec<WildlifeInstance> {
        if self.state.living.rev == 0 {
            return Vec::new();
        }
        let table = spawn_table(
            self.region,
            &self.state.region_hash,
            &self.terrain,
            &self.shore,
            &self.sanctuary,
        );
        let mut out = Vec::with_capacity(table.len);
        for home in table.iter() {
            let pos = current_xz(
                home,
                &self.state.living.wilds,
                &self.terrain,
                &self.shore,
                &self.sanctuary,
            );
            let grounded = self
                .terrain
                .spawn(PositionMm([pos[0], 0, pos[1]]))
                .map_or(PositionMm([pos[0], 0, pos[1]]), |body| body.position);
            let mut member = WildlifeMember::new(
                home.id,
                [i64::from(pos[0]), i64::from(pos[1])],
                [i64::from(home.refuge_xz[0]), i64::from(home.refuge_xz[1])],
                home.resource_value_bp,
                home.profile,
            );
            if let Some(&delta) = self.state.living.wilds.states.active_deltas.get(&home.id)
                && delta.validate_for_member(&member).is_ok()
            {
                member.delta = delta;
            }
            out.push(WildlifeInstance {
                id: home.id,
                species: home.species,
                position: grounded,
                home_xz: home.home_xz,
                refuge_xz: home.refuge_xz,
                member,
            });
        }
        out
    }

    /// Whether horizontal coordinate `xz` is submerged under region water.
    pub fn is_submerged(&self, xz: [i32; 2]) -> bool {
        self.shore.submerged(xz)
    }

    /// Whether horizontal coordinate `xz` is clear of every settlement wall.
    pub fn is_clear_of_walls(&self, xz: [i32; 2]) -> bool {
        self.terrain.obstacles.open(xz, EMBEDDED_MM)
    }

    /// Advance this region as a dormant region to tick `to` via [`Simulation::fast_forward`].
    pub fn fast_forward_dormant(&mut self, to: u64) {
        self.fast_forward(to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use elnath_worldgen::generate;
    use std::collections::BTreeSet;

    fn region(seed: u64) -> Simulation {
        let id = RegionId { seed, x: 0, z: 0 };
        Simulation::new(&generate(id).unwrap(), 1).unwrap()
    }

    /// Whether a creature walking from `from` reaches `home`. The next step
    /// depends only on the position, so a repeated one means it never will.
    fn gets_home(sim: &Simulation, from: [i32; 2], home: [i32; 2]) -> bool {
        let (terrain, shore, sanctuary) = (&sim.terrain, &sim.shore, &sim.sanctuary);
        let mut paths = None;
        let mut seen = BTreeSet::new();
        let mut pos = from;
        while pos != home {
            if !seen.insert(pos) {
                return false;
            }
            let goal = homeward(pos, home, terrain, shore, sanctuary, &mut paths);
            pos = step_member(pos, goal, 36, terrain, shore, sanctuary);
            assert!(can_stand(pos, terrain, shore, sanctuary));
        }
        true
    }

    #[test]
    fn creatures_get_home_past_ponds_and_terrain_rounding() {
        for (seed, from, home) in [
            // Rounding on a slope leaves the last step one millimetre short.
            (1, [103_500, 107_500], [97_500, 107_500]),
            (4, [64_000, 24_500], [58_000, 24_500]),
            // A pond lies across the straight way home.
            (4, [110_053, 127_646], [110_000, 122_000]),
            (5, [33_823, 23_911], [30_000, 21_000]),
            (5, [110_402, 15_575], [114_500, 19_500]),
        ] {
            assert!(gets_home(&region(seed), from, home), "{seed}: {from:?}");
        }
    }

    #[test]
    #[ignore = "wide sweep over generated regions; run with --release or allow minutes"]
    fn creatures_get_home_from_wherever_a_disturbance_leaves_them() {
        let sweep = |seed| {
            let sim = region(seed);
            let (terrain, shore, sanctuary) = (&sim.terrain, &sim.shore, &sim.sanctuary);
            let mut walks = 0;
            for home in compute_spawn_table(sim.region, terrain, shore, sanctuary).iter() {
                // Runs to the refuge and in each direction. Each starts at home:
                // a refuge can lie across water that no walk crosses.
                let run = |goal| {
                    (0..90).fold(home.home_xz, |at, _| {
                        step_member(at, goal, 70, terrain, shore, sanctuary)
                    })
                };
                let runs = REFUGE_DIRS.map(|dir| run([0, 1].map(|k| home.home_xz[k] + dir[k] * 6)));
                for from in std::iter::once(run(home.refuge_xz)).chain(runs) {
                    walks += 1;
                    assert!(
                        gets_home(&sim, from, home.home_xz),
                        "seed {seed}: {from:?} to {:?}",
                        home.home_xz
                    );
                }
            }
            assert!(walks > 0);
        };
        std::thread::scope(|scope| {
            for first in 0..3 {
                scope.spawn(move || (first..12).step_by(3).for_each(sweep));
            }
        });
    }
}
