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
    to_mm(map.get(x + HALO, z + HALO))
}

pub(super) fn to_mm(height: f32) -> i32 {
    (height * HEIGHT_RANGE_MM).round() as i32
}

/// The region's own samples in millimetres, without the halo.
pub fn heights_mm(map: &HeightMap) -> Vec<i32> {
    let mut heights = Vec::with_capacity(SIDE * SIDE);
    for row in map
        .data()
        .as_chunks::<PADDED>()
        .0
        .iter()
        .skip(HALO)
        .take(SIDE)
    {
        heights.extend(row[HALO..HALO + SIDE].iter().copied().map(to_mm));
    }
    heights
}

/// The region with the one sample around it that its border normals read.
/// Erosion needs the rest of the halo, material weights do not.
pub fn with_normal_border(map: &HeightMap) -> HeightMap {
    const CROPPED: usize = SIDE + 2;
    let mut cropped = HeightMap::new(CROPPED, CROPPED, SCALE);
    let rows = map.data().as_chunks::<PADDED>().0.iter().skip(HALO - 1);
    for (to, from) in cropped
        .data_mut()
        .as_chunks_mut::<CROPPED>()
        .0
        .iter_mut()
        .zip(rows)
    {
        to.copy_from_slice(&from[HALO - 1..HALO - 1 + CROPPED]);
    }
    cropped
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
    // World coordinate of a sample, in broad and in detail noise cells.
    let coordinates = |corner: i64| -> [(f64, f64); WINDOW] {
        std::array::from_fn(|i| {
            let w = (corner * STRIDE as i64 + i as i64 - RADIUS as i64) as f64;
            (w / 48., w / 9.)
        })
    };
    let columns = coordinates(cx);
    let mut window = HeightMap::new(WINDOW, WINDOW, SCALE);
    let rows = window.data_mut().as_chunks_mut::<WINDOW>().0.iter_mut();
    for (row, (broad_z, detail_z)) in rows.zip(coordinates(cz)) {
        for (height, (broad_x, detail_x)) in row.iter_mut().zip(columns) {
            let h =
                0.5 + 0.4 * broad.get([broad_x, broad_z]) + 0.1 * detail.get([detail_x, detail_z]);
            *height = h as f32;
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
    // Samples along one axis from which a window can have any weight.
    let reach = |origin: usize| origin.saturating_sub(RADIUS)..(origin + RADIUS).min(PADDED);
    for dz in 0..=1 {
        for dx in 0..=1 {
            let key = (id.seed, i64::from(id.x) + dx, i64::from(id.z) + dz);
            let cell = corners.cell(key);
            let window = cell.get_or_init(|| corner_window(key));

            let ox = HALO + dx as usize * STRIDE;
            let oz = HALO + dz as usize * STRIDE;
            let columns = reach(ox);
            let weights: [f32; PADDED] = std::array::from_fn(|x| influence(x.abs_diff(ox)));
            let heights = map.data_mut();
            for z in reach(oz) {
                let wz = influence(z.abs_diff(oz));
                let from = (z + RADIUS - oz) * WINDOW + columns.start + RADIUS - ox;
                let samples = &window.data()[from..from + columns.len()];
                let row = &mut heights[z * PADDED..][columns.clone()];
                for ((height, sample), wx) in
                    row.iter_mut().zip(samples).zip(&weights[columns.clone()])
                {
                    *height += sample * (wx * wz);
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
