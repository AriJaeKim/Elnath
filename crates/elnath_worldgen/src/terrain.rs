use super::{SIDE, SPACING_MM, WATER_MM};
use elnath_core::RegionId;
use noise::{NoiseFn, Perlin};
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

pub fn elevation(id: RegionId) -> HeightMap {
    let broad = Perlin::new(id.seed as u32);
    let detail = Perlin::new((id.seed >> 32) as u32);
    let mut map = HeightMap::new(PADDED, PADDED, SCALE);
    for dz in 0..=1 {
        for dx in 0..=1 {
            let cx = i64::from(id.x) + dx;
            let cz = i64::from(id.z) + dz;
            let coordinate = |corner, i| (corner * STRIDE as i64 + i as i64 - RADIUS as i64) as f64;
            let mut window = HeightMap::new(WINDOW, WINDOW, SCALE);
            for z in 0..WINDOW {
                for x in 0..WINDOW {
                    let wx = coordinate(cx, x);
                    let wz = coordinate(cz, z);
                    let h = 0.5
                        + 0.4 * broad.get([wx / 48., wz / 48.])
                        + 0.1 * detail.get([wx / 9., wz / 9.]);
                    window.set(x, z, h as f32);
                }
            }
            let mut rain = HydraulicErosion::new(derive_tile_seed(id.seed, cx as i32, cz as i32));
            rain.num_drops = 1500;
            rain.max_steps = 24;
            rain.water_level = WATER;
            rain.erode(&mut window);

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
