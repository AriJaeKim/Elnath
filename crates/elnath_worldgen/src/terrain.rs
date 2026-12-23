use super::{SIDE, SPACING_MM, WATER_MM};
use elnath_core::RegionId;
use noise::{NoiseFn, Perlin};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, OnceLock, PoisonError},
};
use symbios_ground::{HeightMap, HydraulicErosion, ThermalErosion, derive_tile_seed};

pub const HEIGHT_RANGE_MM: f32 = 20_000.;
const PASSES: usize = 4;
// Thermal transfers reach two samples per pass. Keep one more for normals.
pub const HALO: usize = PASSES * 2 + 1;
const PADDED: usize = SIDE + 2 * HALO;
const STRIDE: usize = SIDE - 1;
const RADIUS: usize = 48;
const WINDOW: usize = 2 * RADIUS + 1;
const SCALE: f32 = SPACING_MM as f32 / HEIGHT_RANGE_MM;
const WATER: f32 = WATER_MM as f32 / HEIGHT_RANGE_MM;

pub fn height_mm(map: &HeightMap, x: usize, z: usize) -> i32 {
    (map.get(x + HALO, z + HALO) * HEIGHT_RANGE_MM).round() as i32
}

// Overlapping windows centred on world lattice corners. A droplet modifies
// subsequent trajectories, so a finite halo around region-local rain would
// not suffice. Neighbours replay exactly the same windows near their border.
fn influence(distance: usize) -> f32 {
    let t = RADIUS.saturating_sub(distance) as f32 / (2 * RADIUS - STRIDE) as f32;
    let t = t.min(1.);
    t * t * (3. - 2. * t)
}

/// World seed and lattice corner. The corner past `i32::MAX` is its own key,
/// although its rain seed wraps.
type CornerKey = (u64, i64, i64);
type CornerCell = Arc<OnceLock<HeightMap>>;

/// Eroded corner windows, shared by the up to four regions around each corner.
/// A window depends on its key alone, so a hit changes no output bit.
pub struct CornerCache {
    capacity: usize,
    /// Least recently used first.
    cells: Mutex<VecDeque<(CornerKey, CornerCell)>>,
}

impl CornerCache {
    /// A `capacity` of 0 keeps nothing and erodes every window again.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            cells: Mutex::default(),
        }
    }

    /// The cell of a corner, empty if it is new. Callers erode outside the
    /// lock, and a second one after the same corner waits for the first.
    fn cell(&self, key: CornerKey) -> CornerCell {
        if self.capacity == 0 {
            return CornerCell::default();
        }
        // No code panics halfway through a change to the queue.
        let mut cells = self.cells.lock().unwrap_or_else(PoisonError::into_inner);
        let found = cells.iter().position(|(held, _)| *held == key);
        let entry = found
            .and_then(|index| cells.remove(index))
            .unwrap_or_else(|| (key, CornerCell::default()));
        let cell = Arc::clone(&entry.1);
        if cells.len() == self.capacity {
            cells.pop_front();
        }
        cells.push_back(entry);
        cell
    }
}

fn corner_window((seed, cx, cz): CornerKey) -> HeightMap {
    let broad = Perlin::new(seed as u32);
    let detail = Perlin::new((seed >> 32) as u32);
    let coordinate = |corner, i| (corner * STRIDE as i64 + i as i64 - RADIUS as i64) as f64;
    let mut window = HeightMap::new(WINDOW, WINDOW, SCALE);
    for z in 0..WINDOW {
        for x in 0..WINDOW {
            let wx = coordinate(cx, x);
            let wz = coordinate(cz, z);
            let h =
                0.5 + 0.4 * broad.get([wx / 48., wz / 48.]) + 0.1 * detail.get([wx / 9., wz / 9.]);
            window.set(x, z, h as f32);
        }
    }
    let mut rain = HydraulicErosion::new(derive_tile_seed(seed, cx as i32, cz as i32));
    rain.num_drops = 1500;
    rain.max_steps = 24;
    rain.water_level = WATER;
    rain.erode(&mut window);
    window
}

pub fn elevation(id: RegionId, corners: &CornerCache) -> HeightMap {
    let mut map = HeightMap::new(PADDED, PADDED, SCALE);
    for dz in 0..=1 {
        for dx in 0..=1 {
            let key = (id.seed, i64::from(id.x) + dx, i64::from(id.z) + dz);
            let cell = corners.cell(key);
            let window = cell.get_or_init(|| corner_window(key));

            let ox = HALO + dx as usize * STRIDE;
            let oz = HALO + dz as usize * STRIDE;
            for z in 0..PADDED {
                let wz = influence(z.abs_diff(oz));
                for x in 0..PADDED {
                    let weight = influence(x.abs_diff(ox)) * wz;
                    if weight > 0. {
                        let sample = window.get(x + RADIUS - ox, z + RADIUS - oz);
                        map.set(x, z, map.get(x, z) + sample * weight);
                    }
                }
            }
        }
    }
    ThermalErosion::new()
        .with_iterations(PASSES as u32)
        .with_water_level(WATER)
        .with_talus_angle(250. / HEIGHT_RANGE_MM)
        .with_underwater_talus_angle(150. / HEIGHT_RANGE_MM)
        .erode(&mut map);
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: RegionId = RegionId {
        seed: 42,
        x: -1,
        z: 0,
    };

    fn keys(cache: &CornerCache) -> Vec<CornerKey> {
        let cells = cache.cells.lock().unwrap();
        cells.iter().map(|(key, _)| *key).collect()
    }

    fn bits(map: &HeightMap) -> Vec<u32> {
        let samples = (0..PADDED).flat_map(|z| (0..PADDED).map(move |x| (x, z)));
        samples.map(|(x, z)| map.get(x, z).to_bits()).collect()
    }

    #[test]
    fn neighbours_reuse_two_corners_and_every_sample_keeps_its_bits() {
        let cache = CornerCache::new(8);
        let east = RegionId { x: 0, ..ID };
        let uncached = |id| bits(&elevation(id, &CornerCache::new(0)));
        assert_eq!(bits(&elevation(ID, &cache)), uncached(ID));
        assert_eq!(keys(&cache).len(), 4);
        let shared = cache.cell((42, 0, 0));
        assert!(shared.get().is_some());
        assert_eq!(bits(&elevation(east, &cache)), uncached(east));
        // Two of the four corners are the same allocation, two are new.
        assert_eq!(keys(&cache).len(), 6);
        assert!(Arc::ptr_eq(&shared, &cache.cell((42, 0, 0))));
        // Another seed shares nothing.
        elevation(RegionId { seed: 7, ..ID }, &cache);
        assert_eq!(keys(&cache).iter().filter(|key| key.0 == 7).count(), 4);
    }

    #[test]
    fn a_full_cache_drops_the_corner_used_longest_ago() {
        let cache = CornerCache::new(2);
        let first = cache.cell((1, 0, 0));
        cache.cell((1, 1, 0));
        assert!(Arc::ptr_eq(&first, &cache.cell((1, 0, 0))));
        cache.cell((1, 2, 0));
        assert_eq!(keys(&cache), [(1, 0, 0), (1, 2, 0)]);
        let none = CornerCache::new(0);
        none.cell((1, 0, 0));
        assert_eq!(keys(&none), []);
    }

    #[test]
    fn a_corner_that_panicked_is_eroded_again() {
        let cache = CornerCache::new(4);
        let key = (42, 0, 0);
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            cache.cell(key).get_or_init(|| panic!("injected"));
        }));
        assert!(failed.is_err());
        let cell = cache.cell(key);
        let window = cell.get_or_init(|| corner_window(key));
        assert_eq!(window.get(0, 0), corner_window(key).get(0, 0));
    }
}
