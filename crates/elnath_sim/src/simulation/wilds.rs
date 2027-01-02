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
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

/// Maximum tracked wildlife creatures per region.
pub const MAX_WILDS_CREATURES: usize = MAX_PACK_SIZE;
/// Flora harvest pressure added per successful `Reed` or `TeaLeaf` harvest at `living_rev >= 1`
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
    #[serde(deserialize_with = "elnath_core::bounded::<_, _, MAX_WILDS_CREATURES>")]
    pub wildlife: Vec<WildlifeView>,
    /// Taken from the region since the last midnight. Together with `ecology`
    /// it is what the flora forecast for the next one reads. A message with a
    /// rate outside `0..=CAPACITY_BP` is refused.
    #[serde(deserialize_with = "read_pressure")]
    pub pressure: HarvestPressure,
}

fn read_pressure<'de, D: serde::Deserializer<'de>>(d: D) -> Result<HarvestPressure, D::Error> {
    let pressure = HarvestPressure::deserialize(d)?;
    if !pressure.within_bounds() {
        return Err(serde::de::Error::custom("harvest pressure out of bounds"));
    }
    Ok(pressure)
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

pub(super) struct SpawnTable {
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

#[cfg(test)]
thread_local! {
    pub(super) static SPAWN_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn compute_spawn_table(
    region: RegionId,
    terrain: &Terrain,
    shore: &Shore,
    sanctuary: &Sanctuary,
) -> SpawnTable {
    #[cfg(test)]
    SPAWN_BUILDS.set(SPAWN_BUILDS.get() + 1);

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
            if open_walk(home_xz, pt, terrain, shore, sanctuary) {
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

/// Ticks and read-only views share the same table, including empty results.
fn spawn_table<'a>(
    cache: &'a OnceLock<SpawnTable>,
    region: RegionId,
    terrain: &Terrain,
    shore: &Shore,
    sanctuary: &Sanctuary,
) -> &'a SpawnTable {
    cache.get_or_init(|| compute_spawn_table(region, terrain, shore, sanctuary))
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

/// Sample `i` of `samples` on the straight walk from `a` to `b`, for `i` in
/// `0..=samples`. It lies between the two, so it always fits an `i32`.
fn walk_sample(a: [i32; 2], b: [i32; 2], i: i128, samples: i128) -> [i32; 2] {
    [0, 1].map(|k| {
        let (from, to) = (i128::from(a[k]), i128::from(b[k]));
        (from + (to - from) * i / samples) as i32
    })
}

/// The [`HomePaths`] lattice cell holding `pos`, counted from `home`. Even the
/// full `i32` span is under nine million cells.
fn lattice_cell(pos: [i32; 2], home: [i32; 2]) -> [i32; 2] {
    [0, 1].map(|k| {
        (i64::from(pos[k]) - i64::from(home[k])).div_euclid(i64::from(PATH_CELL_MM)) as i32
    })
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
            let at = walk_sample(a, b, i, samples);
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
        let centre = lattice_cell(pos, self.home);
        let near = (-1..=2).flat_map(|z| (-1..=2).map(move |x| [centre[0] + x, centre[1] + z]));
        near.filter_map(|node| {
            // Drop nodes off the lattice first: their position may not fit an `i32`.
            let cost = self.cost(node)?;
            let at = self.at(node);
            let leg = dist_sq_xz(pos, at).isqrt();
            Some((leg + i128::from(cost), at))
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

/// Record flora harvest pressure on a successful `Reed` or `TeaLeaf` harvest at `living_rev >= 1`.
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
    spawns: &OnceLock<SpawnTable>,
    encoded: &mut Fragment,
) {
    if living.rev == 0 {
        return;
    }
    let table = spawn_table(spawns, region, terrain, shore, sanctuary);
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

/// `ecology` after one midnight under `pressure`. Midnight and its preview share this.
fn after_one_day(
    mut ecology: RegionEcology,
    biome: BiomeKind,
    pressure: HarvestPressure,
) -> RegionEcology {
    ecology.advance_days(1, biome, pressure);
    ecology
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
        eco = after_one_day(eco, biome, pressure);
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

pub(super) fn view_into(wilds: &Wilds, out: &mut WildsView) {
    out.ecology = wilds.ecology;
    out.pressure = wilds.pressure_today;
    out.wildlife.clear();
    out.wildlife.extend(
        wilds
            .states
            .active_deltas
            .iter()
            .map(|(&id, delta)| WildlifeView {
                slot: id as u8,
                state: delta.state,
                threat_level: delta.threat_level,
                target_actor: delta.target_actor,
                alarm_active: delta.alarm_active,
            }),
    );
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

    /// Whether a gather on the solo player's current ground extracts flora.
    pub fn wilds_gather_affects_flora(&self) -> bool {
        self.actor(0)
            .is_some_and(|at| self.material(at) == ItemKind::Reed)
    }

    /// The effective ecology after tonight's midnight, if gathering stops now and
    /// if actor 0 gathers once on the current ground. `None` at `living_rev == 0`.
    ///
    /// Whether another gather is allowed, or can finish in time, is the caller's
    /// question: see [`Simulation::check`] and [`Simulation::task_ticks`].
    pub fn wilds_tonight(&self) -> Option<[RegionEcology; 2]> {
        let now = self.wilds_effective_ecology()?;
        let biome = self.wilds_biome();
        let stop = self.state.living.wilds.pressure_today;
        let mut one_more = stop;
        if self.wilds_gather_affects_flora() {
            one_more.add_flora_bp(GATHER_FLORA_PRESSURE_BP);
        }
        Some([stop, one_more].map(|pressure| after_one_day(now, biome, pressure)))
    }

    fn wilds_spawn_table(&self) -> &SpawnTable {
        spawn_table(
            &self.wild_spawns,
            self.region,
            &self.terrain,
            &self.shore,
            &self.sanctuary,
        )
    }

    /// Read-only hydrated wildlife pack for this region. Empty at `living_rev == 0`.
    pub fn wilds_pack(&self) -> WildlifePack {
        let mut pack = WildlifePack::new();
        if self.state.living.rev == 0 {
            return pack;
        }
        for home in self.wilds_spawn_table().iter() {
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
        let table = self.wilds_spawn_table();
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

    #[test]
    fn a_wilds_view_with_pressure_out_of_bounds_is_refused() {
        use crate::ecology::CAPACITY_BP;
        let read = |[flora_bp, prey_bp, predator_bp]: [u16; 3]| {
            let pressure = HarvestPressure {
                flora_bp,
                prey_bp,
                predator_bp,
            };
            let sent = WildsView {
                pressure,
                ..Default::default()
            };
            let read = serde_json::from_str::<WildsView>(&serde_json::to_string(&sent).unwrap());
            read.map(|view| assert_eq!(view, sent))
        };
        read([CAPACITY_BP; 3]).unwrap();
        for field in 0..3 {
            for bp in [CAPACITY_BP + 1, u16::MAX] {
                let mut rates = [0; 3];
                rates[field] = bp;
                let error = read(rates).unwrap_err().to_string();
                assert!(error.contains("harvest pressure out of bounds"), "{error}");
            }
        }
    }

    #[test]
    fn a_wilds_view_with_more_wildlife_than_a_region_holds_is_refused() {
        let creature = WildlifeView {
            slot: 0,
            state: WildlifeState::default(),
            threat_level: 0,
            target_actor: None,
            alarm_active: false,
        };
        views::assert_list_cap(MAX_WILDS_CREATURES, |count| WildsView {
            wildlife: vec![creature; count],
            ..Default::default()
        });
    }

    #[test]
    fn walk_and_lattice_math_survive_the_coordinate_limits() {
        let (low, high) = ([i32::MIN, 0], [i32::MAX, 0]);
        let samples = dist_sq_xz(low, high).isqrt() / PATH_SAMPLE_MM + 1;
        for (a, b) in [(low, high), (high, low)] {
            assert_eq!(walk_sample(a, b, 0, samples), a);
            assert_eq!(walk_sample(a, b, samples, samples), b);
            let [x, z] = walk_sample(a, b, 1, 2);
            assert!((-1..=0).contains(&x) && z == 0, "{x}");
        }
        assert_eq!(lattice_cell(high, low), [8_589_934, 0]);
        assert_eq!(lattice_cell(low, high), [-8_589_935, 0]);
        assert_eq!(lattice_cell([499, -1], [0, 0]), [0, -1]);

        // Too far from home for the lattice: no way home, and no overflow.
        let sim = region(1);
        let side = (2 * PATH_REACH + 1) as usize;
        for (pos, home) in [(high, low), (low, high)] {
            let paths = HomePaths {
                home,
                cost_mm: vec![0; side * side],
            };
            let next = paths.next(pos, &sim.terrain, &sim.shore, &sim.sanctuary);
            assert_eq!(next, None);
        }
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

    // Pasture-ledge audit: does the dry-route check shared by the refuge
    // selector and the walk home agree with the stepper and a 1 mm scan?

    const LEDGE_SPACING_MM: i32 = 2_000;
    /// 32 m square, wide enough for a row outside the stall's sanctuary.
    const LEDGE_SIDE: i32 = 17;
    const LEDGE_WATER_MM: i32 = 7_000;
    const LEDGE_BANK_MM: i32 = 7_900;
    /// Grid row the walks follow. The only sanctuary is 8 m around a stall
    /// at `[4_000, 4_000]`.
    const LEDGE_ROW_MM: i32 = 24_000;

    /// A synthetic region with its ground height given per grid node.
    struct Ledge {
        id: RegionId,
        terrain: Terrain,
        shore: Shore,
        sanctuary: Sanctuary,
    }

    impl Ledge {
        /// Water is stored only on nodes at or below the surface.
        fn new(seed: u64, height_mm: impl Fn([i32; 2]) -> i32) -> Self {
            let nodes = (0..LEDGE_SIDE).flat_map(|z| (0..LEDGE_SIDE).map(move |x| [x, z]));
            let heights_mm: Vec<_> = nodes.map(height_mm).collect();
            let stall = PositionMm([4_000, 0, 4_000]);
            let region = crate::Region {
                schema: 2,
                generator: 2,
                // Region [0, 0] would add the flooded-road sanctuary.
                id: RegionId { seed, x: 1, z: 0 },
                side: LEDGE_SIDE as u16,
                spacing_mm: LEDGE_SPACING_MM as u32,
                water_mm: heights_mm
                    .iter()
                    .map(|&h| (h <= LEDGE_WATER_MM).then_some(LEDGE_WATER_MM))
                    .collect(),
                biome_weights: vec![[255, 0, 0, 0]; heights_mm.len()],
                heights_mm,
                scatter: Vec::new(),
                settlement: crate::Settlement {
                    centre: stall,
                    plaza: None,
                    roads: Vec::new(),
                    buildings: Vec::new(),
                },
            };
            Self {
                id: region.id,
                terrain: Terrain::new(&region).unwrap(),
                shore: Shore::new(&region),
                sanctuary: Sanctuary::from_region(&region, stall),
            }
        }

        /// Banks everywhere but one trough column, `dip_mm` below the water.
        fn trough(seed: u64, column: i32, dip_mm: i32) -> Self {
            Self::new(seed, |[x, _]| {
                if x == column {
                    LEDGE_WATER_MM - dip_mm
                } else {
                    LEDGE_BANK_MM
                }
            })
        }

        fn open(&self, a: [i32; 2], b: [i32; 2]) -> bool {
            open_walk(a, b, &self.terrain, &self.shore, &self.sanctuary)
        }

        /// How the selector ranks `refuge` for a creature living at `home`.
        fn choice(&self, home: [i32; 2], refuge: [i32; 2]) -> Choice {
            let min_refuge_sq = i128::from(MIN_REFUGE_DIST_MM).pow(2);
            if dist_sq_xz(home, refuge) < min_refuge_sq
                || !valid_wildlife_spot(refuge, &self.terrain, &self.shore, &self.sanctuary)
            {
                Choice::NoMovement
            } else if self.open(home, refuge) {
                Choice::PreferredClear
            } else {
                Choice::Fallback
            }
        }

        fn spawns(&self) -> SpawnTable {
            compute_spawn_table(self.id, &self.terrain, &self.shore, &self.sanctuary)
        }

        /// Steps a fleeing creature from `a` straight at `b`.
        fn replay(&self, a: [i32; 2], b: [i32; 2], wet: impl Fn(i32) -> bool) -> Replay {
            let mut replay = Replay::default();
            let (mut pos, mut last) = (a, [0i64; 2]);
            for _ in 0..LEDGE_REPLAY_TICKS {
                if pos == b {
                    break;
                }
                let next = step_member(
                    pos,
                    b,
                    crate::pve::DEFAULT_FLEE_SPEED_MM_PER_TICK,
                    &self.terrain,
                    &self.shore,
                    &self.sanctuary,
                );
                let step = [0, 1].map(|k| i64::from(next[k] - pos[k]));
                replay.ticks += 1;
                if step == [0; 2] {
                    replay.stalls += 1;
                } else {
                    if step[0] * last[0] + step[1] * last[1] < 0 {
                        replay.reversals += 1;
                    }
                    last = step;
                }
                // Every millimetre crossed counts, not only where the tick ends.
                replay.water_entries += usize::from(wet_between(pos[0], next[0], &wet));
                pos = next;
            }
            replay.arrived = pos == b;
            replay.end = pos;
            replay
        }
    }

    /// Twice the ticks of a level 6 m walk, so a slow slope is not a failure.
    const LEDGE_REPLAY_TICKS: usize = 200;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Choice {
        PreferredClear,
        Fallback,
        NoMovement,
    }

    #[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
    struct Replay {
        arrived: bool,
        end: [i32; 2],
        ticks: usize,
        stalls: usize,
        /// Moves pointing backwards along the previous move.
        reversals: usize,
        /// Ticks whose move touched water.
        water_entries: usize,
    }

    /// Whether the trough is wet at `x`, from its cross-section alone: the bank
    /// rises linearly over one cell on either side. Shares no code with `Shore`.
    fn trough_wet(x: i32, trough_mm: i32, dip_mm: i32) -> bool {
        let rise = LEDGE_BANK_MM - LEDGE_WATER_MM + dip_mm;
        let from_trough = (x - trough_mm).abs();
        from_trough < LEDGE_SPACING_MM && from_trough * rise < dip_mm * LEDGE_SPACING_MM
    }

    /// Whether any whole millimetre of X from `a` to `b` is wet. The trough
    /// runs along Z, so this covers sloping walks too.
    fn wet_between(a: i32, b: i32, wet: impl Fn(i32) -> bool) -> bool {
        (a.min(b)..=a.max(b)).any(wet)
    }

    #[test]
    fn pasture_ledge_narrow_trough_is_not_a_preferred_refuge() {
        let ledge = Ledge::trough(1, 1, 100);
        let wet = |x| trough_wet(x, 2_000, 100);
        let submerged = |x| ledge.shore.submerged([x, LEDGE_ROW_MM]);
        let found: Vec<_> = (500..=6_500).filter(|&x| submerged(x)).collect();
        assert_eq!(found, (1_801..=2_199).collect::<Vec<_>>());
        assert!((500..=6_500).all(|x| submerged(x) == wet(x)));

        // Five interior points, the selector's former check, step over it.
        let sparse = (1..6).map(|i| 500 + 6_000 * i / 6);
        let sparse: Vec<_> = sparse.collect();
        assert_eq!(sparse, [1_500, 2_500, 3_500, 4_500, 5_500]);
        assert!(!sparse.into_iter().any(submerged));

        let samples = 6_000 / PATH_SAMPLE_MM as i32 + 1;
        let fine = (1..=samples).map(|i| 500 + 6_000 * i / samples);
        let fine_wet: Vec<_> = fine.filter(|&x| submerged(x)).collect();
        assert_eq!(fine_wet, [1_940, 2_180]);

        let [a, b] = [500, 6_500].map(|x| [x, LEDGE_ROW_MM]);
        for (a, b) in [(a, b), (b, a)] {
            assert_eq!(ledge.choice(a, b), Choice::Fallback);
            assert!(!ledge.replay(a, b, wet).arrived);
        }
    }

    #[test]
    fn pasture_ledge_matrix_selector_agrees_with_the_stepper() {
        // Four cells in, so the -250 mm start keeps clear of the region wall.
        const COLUMN: i32 = 5;
        const TROUGH_MM: i32 = COLUMN * LEDGE_SPACING_MM;
        let mut cases = 0;
        let (mut preferred, mut fallback) = (0, 0);
        let (mut misses, mut false_alarms) = (0, 0);
        let (mut stepper_errors, mut incomplete) = (0, 0);
        // Over the blocked walks only: clear ones are checked case by case.
        let (mut stalls, mut reversals) = (0, 0);
        for dip_mm in [0, 50, 100, 200] {
            let ledge = Ledge::trough(1, COLUMN, dip_mm);
            let wet = |x| trough_wet(x, TROUGH_MM, dip_mm);
            for offset_mm in [-250, 0, 250] {
                for length_mm in [4_000, 6_000] {
                    // 500 mm into the cell before the trough.
                    let near = TROUGH_MM - LEDGE_SPACING_MM + 500 + offset_mm;
                    let ends = [near, near + length_mm].map(|x| [x, LEDGE_ROW_MM]);
                    for x in near..=near + length_mm {
                        let at = [x, LEDGE_ROW_MM];
                        assert_eq!(ledge.shore.submerged(at), wet(x), "dip {dip_mm} at {at:?}");
                        assert!(!ledge.sanctuary.contains(at));
                    }
                    for (way, a, b) in
                        [("forward", ends[0], ends[1]), ("reverse", ends[1], ends[0])]
                    {
                        cases += 1;
                        let case = format!("dip {dip_mm} offset {offset_mm} {length_mm} mm {way}");
                        for end in [a, b] {
                            assert!(
                                valid_wildlife_spot(
                                    end,
                                    &ledge.terrain,
                                    &ledge.shore,
                                    &ledge.sanctuary
                                ),
                                "{case}"
                            );
                        }
                        let oracle = !wet_between(a[0], b[0], wet);
                        let choice = ledge.choice(a, b);
                        let clear = choice == Choice::PreferredClear;
                        let replay = ledge.replay(a, b, wet);

                        match choice {
                            Choice::PreferredClear => preferred += 1,
                            Choice::Fallback => fallback += 1,
                            Choice::NoMovement => panic!("{case}: refuge refused"),
                        }
                        misses += usize::from(clear && !oracle);
                        false_alarms += usize::from(!clear && oracle);
                        stepper_errors += usize::from(replay.arrived != oracle);
                        incomplete += usize::from(!replay.arrived);
                        assert_eq!(clear, dip_mm == 0, "{case}");
                        assert_eq!(replay.water_entries, 0, "{case}: {replay:?}");
                        if clear {
                            assert!(replay.arrived, "{case}: {replay:?}");
                            assert_eq!((replay.stalls, replay.reversals), (0, 0), "{case}");
                            assert_eq!(replay.end, b, "{case}");
                        } else {
                            stalls += replay.stalls;
                            reversals += replay.reversals;
                        }
                    }
                }
            }
        }
        println!(
            "{cases} cases: {preferred} preferred clear, {fallback} fallback; \
             {misses} misses, {false_alarms} false alarms; \
             stepper {stepper_errors} errors, {incomplete} incomplete; \
             blocked walks {stalls} stalls, {reversals} reversals"
        );
        assert_eq!(cases, 48);
        assert_eq!((preferred, fallback), (12, 36));
        assert_eq!((misses, false_alarms), (0, 0));
        assert_eq!((stepper_errors, incomplete), (0, 36));
        // A blocked creature never finishes, by standing still or turning back.
        assert!(stalls + reversals > 0);
    }

    #[test]
    fn pasture_ledge_selector_separates_clear_fallback_and_no_movement() {
        let islands = |nodes: &'static [[i32; 2]]| {
            Ledge::new(1, move |node| {
                if nodes.contains(&node) {
                    LEDGE_BANK_MM
                } else {
                    LEDGE_WATER_MM - 1_000
                }
            })
        };
        // Dry ground less than 1 m from the only home: nowhere to run.
        let alone = islands(&[[12, 12]]).spawns();
        assert_eq!(alone.len, 1);
        assert!(alone.iter().all(|home| home.refuge_xz == home.home_xz));

        // Two islands 6 m apart: each one's only refuge is over the water.
        let pair = islands(&[[9, 12], [12, 12]]);
        let table = pair.spawns();
        assert_eq!(table.len, 2);
        for home in table.iter() {
            assert_ne!(home.refuge_xz, home.home_xz);
            assert_eq!(pair.choice(home.home_xz, home.refuge_xz), Choice::Fallback);
        }

        // Open pasture with one trough: always a preferred refuge, and never
        // one with the trough between.
        let (mut homes, mut across_water) = (0, 0);
        for seed in 1..=16 {
            let ledge = Ledge::trough(seed, 8, 100);
            for home in ledge.spawns().iter() {
                let (a, b) = (home.home_xz, home.refuge_xz);
                assert_eq!(ledge.choice(a, b), Choice::PreferredClear, "seed {seed}");
                homes += 1;
                across_water +=
                    usize::from(wet_between(a[0], b[0], |x| trough_wet(x, 16_000, 100)));
            }
        }
        println!("{homes} generated homes, {across_water} refuges across the trough");
        assert!(homes > 0);
        assert_eq!(across_water, 0);
    }
}
