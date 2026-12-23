//! Pinned output of the generator, the navigation bake and its routes. Speed
//! work must leave every hash alone. A deliberate content change bumps
//! `REGION_GENERATOR` or `NAV_SCHEMA` and records new hashes in the same commit.
use elnath_core::{
    BuildingKind, PositionMm, REGION_GENERATOR, REGION_SCHEMA, Region, RegionId, Settlement,
    WorldBundle, digest,
};
use elnath_worldgen::{MAX_CLEARANCE_MM, NavBake, RegionGenerator, generate};
use std::thread;

/// Seed at region (0, 0), region hash, navigation hash, hash of [`routes`].
const PINS: [(u64, &str, &str, &str); 6] = [
    (
        0,
        "40eb198ceac1b317fc9dd9def212b0c7b98e376b9fa8c4198881260eec759ff2",
        "b0e560996db7372ef95f5acacec1c9a27684ad69200993f590bb5a2f36ffefea",
        "35a838676a4ec16da5e699db83d840cc433b1f64ee83dfabfa7b50fbbb083567",
    ),
    (
        5,
        "a02de082e5989ed8d8f352f2277c51ecc9b5f32dac1559370866c650cfe0c964",
        "c0aa0e3a0c6bef73ba41d5f8a0795f6b065cd0b196bf5ccb485a3233b5e55220",
        "2315ad61c0546bb1bc7582f749169bad0d1a903e8bf30e70118318981e4d6af5",
    ),
    (
        8,
        "f40dfe913ce844ff355666f35e0c3d36cf6a8d6aecbf03571d06eec4fc4d909a",
        "5833a888fba7d8479562b1240d4d6110c82f10a336d5885c8594e4ac57f810f0",
        "30fb4a0cbf3007957a8262863e7a871409aa323fe72abb11b60bb8d6929dc6d4",
    ),
    (
        42,
        "e5853210fc0e88c1b64909202ab64ce2db19160d24c3c2459867cd44ce639db4",
        "bf59c29f3b280b05cf81fddd6366590166ab3f7ca1659503a8bae77339feecee",
        "d0c6fe5c06671a0f7e2d5741846afed21cb1081096ff83d1249e771d487cfe13",
    ),
    (
        99,
        "e2ebdcec23d1848a756f79d21bb9e76b2fadf820306b752b3424b99e8889454b",
        "f4058727861e64581c930eb06f767843646d21c7ca4d4aa88bb1f105d237d2c5",
        "4d277ff805335694789e17f758dcc1c5b9ecf45dfaa80658286d28b5d75c6911",
    ),
    (
        1337,
        "f607c6e6000c4e374218eeaec4fb40593c44efe698a3d553118e9fd75058fb7c",
        "15364babd95aabe605e389e022d952812664ef2e25273816440b588edcbf1300",
        "fcf8697ae3d2a8e0387de7f71353de4b6b4e5940d94b4e923c7cc6b0aa220fca",
    ),
];
/// One hash over the 64 home regions of the `elnath_sim` seed sweep.
const SWEEP_PIN: &str = "da411b8a71289d79dabffd911f814219126e4e78cf00577fa2bd38aad10bbd71";
/// One hash over negative, distant and extreme region coordinates.
const COORDINATES_PIN: &str = "5dff582715146c12c183e33d2b644105d490c338720b35ce5c32b5af6eca7b3e";
/// One hash over [`synthetic`] grids that the generator never makes.
const SYNTHETIC_PIN: &str = "0e4b689be848b042d3411de015ecf846fb0fb5f807f632c54be5a2c0bd95b675";

const CLEARANCES_MM: [u32; 4] = [1, 450, 1_000, MAX_CLEARANCE_MM];
const SPREAD: u64 = 0x9E37_79B9_7F4A_7C15;

type Hashes = [String; 3];

/// Routes from the settlement centre and between scattered samples, blocked
/// and disconnected ones included, at every clearance and at a tight budget.
fn routes(bundle: &WorldBundle) -> String {
    let region = &bundle.region;
    let side = usize::from(region.side);
    let [x, _, z] = region.settlement.centre.0;
    let centre = [x, z].map(|mm| mm as usize / region.spacing_mm as usize);
    let sample = |i: usize| [i % side, i / side];
    let mut found = Vec::new();
    for clearance in CLEARANCES_MM {
        let nav = NavBake::bake_with_clearance(bundle, clearance).unwrap();
        let all = nav.cells.len();
        for i in (0..all).step_by(37) {
            let (to, far) = (sample(i), sample((i * 31 + 7) % all));
            found.push(nav.find_path_mm(centre, to, all));
            found.push(nav.find_path_mm(to, far, all));
            found.push(nav.find_path_mm(centre, to, 60));
        }
    }
    assert!(found.iter().any(Option::is_none));
    digest(&found).unwrap()
}

fn hashes(bundle: &WorldBundle) -> Hashes {
    let nav = NavBake::bake(bundle).unwrap();
    nav.verify().unwrap();
    [bundle.blake3.clone(), nav.digest, routes(bundle)]
}

/// [`hashes`] of every region in order, computed on up to four threads.
fn hash_all(ids: &[RegionId]) -> Vec<Hashes> {
    let threads = thread::available_parallelism().map_or(1, |n| n.get().min(4));
    thread::scope(|scope| {
        let running: Vec<_> = ids
            .chunks(ids.len().div_ceil(threads))
            .map(|ids| {
                scope.spawn(|| {
                    let hash = |&id| hashes(&generate(id).unwrap());
                    ids.iter().map(hash).collect::<Vec<_>>()
                })
            })
            .collect();
        let done = running.into_iter().map(|part| part.join().unwrap());
        done.flatten().collect()
    })
}

fn home(seed: u64) -> RegionId {
    RegionId { seed, x: 0, z: 0 }
}

#[test]
fn six_seeds_keep_their_region_navigation_and_route_hashes() {
    let ids = PINS.map(|(seed, ..)| home(seed));
    let cached = RegionGenerator::default();
    for ((seed, region, nav, routes), found) in PINS.into_iter().zip(hash_all(&ids)) {
        assert_eq!(found, [region, nav, routes], "seed {seed}");
        let cached = cached.generate(home(seed)).unwrap();
        assert_eq!(cached.blake3, region, "seed {seed} from cached corners");
    }
}

#[test]
fn the_sixty_four_seed_sweep_keeps_its_hash() {
    let edges = [0, 1, 7, 8, 42, 99, u32::MAX as u64, u64::MAX - 1, u64::MAX];
    let spread = (1..).map(|i: u64| i.wrapping_mul(SPREAD));
    let ids: Vec<_> = edges.into_iter().chain(spread).take(64).map(home).collect();
    let found = hash_all(&ids);
    assert_eq!(digest(&found).unwrap(), SWEEP_PIN, "{found:#?}");
}

#[test]
fn distant_and_extreme_coordinates_keep_their_hash() {
    let ids = [
        (42, -1, 0),
        (42, 1, 0),
        (42, 0, 1),
        (99, -3, 7),
        (1337, 12_345, -54_321),
        (0, i32::MIN, i32::MAX),
        (9999, i32::MAX, i32::MIN),
        (u64::MAX, -1, 0),
    ]
    .map(|(seed, x, z)| RegionId { seed, x, z });
    let found = hash_all(&ids);
    assert_eq!(digest(&found).unwrap(), COORDINATES_PIN, "{found:#?}");
}

/// SplitMix64, so the fixtures depend on no library.
struct Rolls(u64);

impl Rolls {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(SPREAD);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

/// Rough ground, ponds and off-grid, overlapping, outside, empty and enormous
/// buildings on grids of any side and spacing.
fn synthetic(seed: u64, lot: &elnath_core::Building) -> WorldBundle {
    let mut rolls = Rolls(seed);
    let side = 3 + rolls.below(30) as usize;
    let spacing = [1, 2, 3, 899, 900, 901, 2000, 5001][rolls.below(8) as usize];
    let width = (side as u64 - 1) * u64::from(spacing);
    let rise = 1 + rolls.below(u64::from(spacing) * 2);
    let heights_mm: Vec<_> = (0..side * side)
        .map(|_| rolls.below(rise) as i32 - (rise / 2) as i32)
        .collect();
    let water_mm = (0..side * side)
        .map(|_| (rolls.below(9) == 0).then_some(i32::MAX))
        .collect();
    let mut buildings = Vec::new();
    for _ in 0..rolls.below(9) {
        let mut lot = lot.clone();
        let base = [(); 2].map(|()| match rolls.below(12) {
            0 => i32::MIN,
            1 => i32::MAX,
            _ => rolls.below(width + 4 * u64::from(spacing)) as i32 - 2 * spacing as i32,
        });
        let size = [(); 2].map(|()| match rolls.below(16) {
            0 => 0,
            1 => u32::MAX,
            _ => rolls.below(u64::from(spacing) * 4) as u32,
        });
        lot.base = PositionMm([base[0], 0, base[1]]);
        lot.size_mm = [size[0], 3000, size[1]];
        buildings.push(lot);
    }
    let middle = ((side / 2) as u32 * spacing) as i32;
    WorldBundle::new(Region {
        schema: REGION_SCHEMA,
        generator: REGION_GENERATOR,
        id: home(seed),
        side: side as u16,
        spacing_mm: spacing,
        heights_mm,
        water_mm,
        biome_weights: vec![[255, 0, 0, 0]; side * side],
        scatter: vec![],
        settlement: Settlement {
            centre: PositionMm([middle, 0, middle]),
            roads: vec![],
            plaza: None,
            buildings,
        },
    })
    .unwrap()
}

#[test]
fn grids_the_generator_never_makes_keep_their_hash() {
    let lots = generate(home(42)).unwrap().region.settlement.buildings;
    let lot = lots.iter().find(|b| b.kind == BuildingKind::Cottage);
    let mut blocked = [0; 3];
    let mut found = Vec::new();
    for seed in 0..400 {
        let bundle = synthetic(seed, lot.unwrap());
        for clearance in CLEARANCES_MM {
            let nav = NavBake::bake_with_clearance(&bundle, clearance).unwrap();
            nav.verify().unwrap();
            blocked[0] += nav.blocked_water_count;
            blocked[1] += nav.blocked_slope_count;
            blocked[2] += nav.blocked_building_count;
            let last = nav.side - 1;
            let corner = nav.find_path_mm([0, 0], [last, last], usize::MAX);
            found.push((nav.digest, corner));
        }
    }
    assert!(blocked.iter().all(|&count| count > 1000), "{blocked:?}");
    assert!(found.iter().any(|(_, route)| route.is_some()));
    assert_eq!(digest(&found).unwrap(), SYNTHETIC_PIN);
}
