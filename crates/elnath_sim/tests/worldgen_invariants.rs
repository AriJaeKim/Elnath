//! Headless checks against real generated bundles and the public Atlas save path.
use elnath_sim::{RegionIntent::*, *};
use elnath_worldgen::{NavBake, generate, generate_reachable};
use serde_json::Value;
use std::time::Instant;

const SEEDS: [u64; 8] = [0, 1, 7, 42, 99, 1337, 9999, u64::MAX / 3];
const HOME: RegionCoord = [0, 0];
const WEST: RegionCoord = [-1, 0];
const FRESH_LIMIT_BYTES: usize = 384;
const EXPLORED_LIMIT_BYTES: usize = 64 * 1024;
const STEP: i16 = MM_PER_TICK as i16;
const CELL_MM: i32 = 500;
const CAPSULE_MM: i32 = 310; // radius plus controller skin

fn xz(PositionMm([x, _, z]): PositionMm) -> [i32; 2] {
    [x, z]
}

fn footprint(b: &Building) -> ([i32; 2], [i32; 2]) {
    let [w, _, d] = b.size_mm;
    (xz(b.base), [w, d].map(|v| v.div_ceil(2) as i32))
}

fn check_region(r: &Region, sim: &Simulation) {
    let id = r.id;
    let town = &r.settlement;
    let width = (i32::from(r.side) - 1) * r.spacing_mm as i32;
    let spawn = xz(sim.actor(0).unwrap());
    assert_eq!(spawn, xz(town.centre), "{id:?} displaced spawn");
    assert_eq!(sim.residents().len(), town.buildings.len());
    let inside =
        |p: [i32; 2], half: [i32; 2]| (0..2).all(|i| half[i] <= p[i] && p[i] <= width - half[i]);
    assert_eq!(town.plaza.is_some(), !town.buildings.is_empty(), "{id:?}");
    if let Some(plaza) = &town.plaza {
        assert_eq!(plaza.centre, town.centre);
        assert!(inside(
            spawn,
            plaza.size_xz_mm.map(|v| v.div_ceil(2) as i32)
        ));
        for kind in [BuildingKind::Cottage, BuildingKind::Forge] {
            assert!(
                town.buildings.iter().any(|b| b.kind == kind),
                "{id:?} {kind:?}"
            );
        }
    }
    for (slot, b) in town.buildings.iter().enumerate() {
        let (p, half) = footprint(b);
        assert!(inside(p, half), "{id:?} lot {slot}");
        let separate = |(other, extent): ([i32; 2], [i32; 2])| {
            (0..2).any(|i| (p[i] - other[i]).abs() >= half[i] + extent[i])
        };
        assert!(
            town.buildings[..slot].iter().map(footprint).all(separate),
            "{id:?} overlap at {slot}"
        );
        if let Some(plaza) = &town.plaza {
            assert!(
                separate((spawn, plaza.size_xz_mm.map(|v| v.div_ceil(2) as i32))),
                "{id:?} plaza overlaps {slot}"
            );
        }
    }

    check_routes(r, sim, width, spawn);
}

// Four-way connectivity on the ground plane. The half-metre lattice contains
// every generated bench, plot and sample. A step cannot skip a building.
fn check_routes(r: &Region, sim: &Simulation, width: i32, spawn: [i32; 2]) {
    let id = r.id;
    let town = &r.settlement;
    let side = width / CELL_MM + 1;
    let index = |[x, z]: [i32; 2]| ((z / CELL_MM) * side + x / CELL_MM) as usize;
    let footprints: Vec<_> = town.buildings.iter().map(footprint).collect();
    let mut open = vec![false; (side * side) as usize];
    for z in 1..side - 1 {
        for x in 1..side - 1 {
            let p = [x * CELL_MM, z * CELL_MM];
            open[index(p)] = footprints.iter().all(|&(base, half)| {
                (0..2).any(|i| (p[i] - base[i]).abs() >= half[i] + CAPSULE_MM)
            });
        }
    }
    let mut reached = vec![false; open.len()];
    let mut stack = vec![index(spawn)];
    let stride = side as usize;
    while let Some(i) = stack.pop() {
        if open[i] && !reached[i] {
            reached[i] = true;
            stack.extend([i - 1, i + 1, i - stride, i + stride]);
        }
    }
    let reachable = |p: [i32; 2]| {
        assert!(
            p.iter()
                .all(|&v| (CAPSULE_MM..=width - CAPSULE_MM).contains(&v))
                && p.iter().all(|v| v % CELL_MM == 0)
                && reached[index(p)],
            "{id:?} blocked or out of bounds at {p:?}"
        );
    };
    reachable(spawn);
    for (slot, b) in town.buildings.iter().enumerate() {
        reachable(sim.bench(slot).unwrap());
        reachable(sim.plot(slot).unwrap());
        // Not every station is assigned to a resident. Check each +X approach.
        let ([x, z], [hx, _]) = footprint(b);
        reachable([x + hx + 1000, z]);
    }
    for zone in &r.scatter {
        for &site in zone.foliage_sites.iter().chain(&zone.prop_sites) {
            reachable(xz(site));
        }
    }
    // Gathering uses the dominant biome underfoot, independent of scatter.
    let mut found = [false; 3];
    let s = usize::from(r.side);
    for (i, water) in r.water_mm.iter().enumerate() {
        let [x, z] = [i % s, i / s].map(|v| v as i32 * r.spacing_mm as i32);
        if water.is_none() && open[index([x, z])] {
            reachable([x, z]);
            match sim.material(PositionMm([x, 0, z])) {
                ItemKind::Reed => found[0] = true,
                ItemKind::Clay => found[1] = true,
                ItemKind::Ore => found[2] = true,
                other => panic!("{id:?} unexpected {other:?}"),
            }
        }
    }
    assert_eq!(found, [true; 3], "{id:?} reachable reed, clay, ore");
}

#[test]
fn generated_grid_repeats_and_has_open_stations_and_materials() {
    for seed in SEEDS {
        for x in -1..=1 {
            for z in -1..=1 {
                let id = RegionId { seed, x, z };
                let bundle = generate(id).unwrap();
                assert_eq!(bundle.region.id, id);
                assert!(
                    bundle == generate(id).unwrap(),
                    "{id:?} bundle or digest changed"
                );
                let sim = Simulation::new(&bundle, 1).unwrap();
                check_region(&bundle.region, &sim);
            }
        }
    }
}

/// Bits for reed, clay and ore on the interior samples an actor can walk to from
/// its spawn. This reads the terrain and the simulation alone, never `NavBake`,
/// so it can catch a repair that trusted a wrong bake or component.
fn spawn_material_mask(r: &Region) -> u8 {
    let sim = Simulation::new(&WorldBundle::new(r.clone()).unwrap(), 1).unwrap();
    let side = usize::from(r.side);
    let spacing = r.spacing_mm as i32;
    let footprints: Vec<_> = r.settlement.buildings.iter().map(footprint).collect();
    let at = |i: usize| [i % side, i / side].map(|v| v as i32 * spacing);
    // How many border lines a sample lies on: 0 inside, 2 in a corner.
    let axes = |i: usize| {
        let lines = [i % side, i / side];
        lines.iter().filter(|&&v| v % (side - 1) == 0).count()
    };
    let beside = |i: usize| {
        let [x, z] = [i % side, i / side];
        let mut list = Vec::with_capacity(4);
        list.extend((x > 0).then(|| i - 1));
        list.extend((x + 1 < side).then_some(i + 1));
        list.extend((z > 0).then(|| i - side));
        list.extend((z + 1 < side).then_some(i + side));
        list
    };
    // The walking policy: at most one millimetre up or down per two across. A
    // steep step blocks the end that fewer regions share, or both on a tie.
    let open = |i: usize| {
        let p = at(i);
        r.water_mm[i].is_none()
            && beside(i).into_iter().all(|j| {
                axes(i) > axes(j) || r.heights_mm[i].abs_diff(r.heights_mm[j]) <= r.spacing_mm / 2
            })
            && footprints
                .iter()
                .all(|&(base, half)| (0..2).any(|k| (p[k] - base[k]).abs() >= half[k] + 450))
    };
    let spawn = xz(sim.actor(0).unwrap()).map(|v| ((v + spacing / 2) / spacing) as usize);
    let start = spawn[1] * side + spawn[0];
    assert!(open(start), "{:?} spawn", r.id);
    let mut reached = vec![false; side * side];
    let mut stack = vec![start];
    let mut mask = 0;
    while let Some(i) = stack.pop() {
        if std::mem::replace(&mut reached[i], true) {
            continue;
        }
        if axes(i) == 0 {
            let [x, z] = at(i);
            mask |= match sim.material(PositionMm([x, 0, z])) {
                ItemKind::Reed => 1,
                ItemKind::Clay => 2,
                ItemKind::Ore => 4,
                other => panic!("{:?} unexpected {other:?}", r.id),
            };
        }
        stack.extend(beside(i).into_iter().filter(|&j| !reached[j] && open(j)));
    }
    mask
}

// All missing-ore cases from the 64-seed, nine-region sweep.
const RESOURCE_CASES: [(u64, i32, i32); 13] = [
    (242678309088164554, 1, 1),
    (1663341875487337577, 0, -1),
    (4354685564936845354, 1, -1),
    (4990025626462012731, 0, 1),
    (5625365687987180108, 0, 0),
    (5625365687987180108, 1, 0),
    (6896045811037514862, 1, -1),
    (8316709377436687885, -1, -1),
    (10615391314449192839, -1, 1),
    (12036054880848365862, 1, 0),
    (12671394942373533239, 1, 1),
    (13942075065423867993, 1, 1),
    (14334736817860870816, 1, 1),
];

#[test]
#[ignore = "compare legacy and opt-in bundles over 64 nine-region neighbourhoods"]
fn reachable_generation_changes_only_the_thirteen_missing_ore_regions() {
    let edges = [
        0,
        1,
        7,
        8,
        42,
        99,
        u64::from(u32::MAX),
        u64::MAX - 1,
        u64::MAX,
    ];
    let spread = (1..).map(|i: u64| i.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let generator = elnath_worldgen::RegionGenerator::default();
    let mut changed = Vec::new();
    for seed in edges.into_iter().chain(spread).take(64) {
        for x in -1..=1 {
            for z in -1..=1 {
                let id = RegionId { seed, x, z };
                let legacy = generator.generate(id).unwrap();
                let reachable = generator.generate_reachable(id).unwrap();
                assert_eq!(spawn_material_mask(&reachable.region), 0b111, "{id:?}");
                if legacy != reachable {
                    assert_eq!(spawn_material_mask(&legacy.region), 0b011, "{id:?}");
                    changed.push((seed, x, z));
                }
            }
        }
    }
    changed.sort_unstable();
    assert_eq!(changed, RESOURCE_CASES);
}

// Walk the baked path using real movement intents. Correct for slope drift
// each tick and require each waypoint within 40 mm before turning.
fn follow_path(sim: &mut Simulation, path: &[[i32; 2]], id: RegionId) {
    for &[x, z] in path {
        for tick in 0.. {
            let [px, pz] = xz(sim.actor(0).unwrap());
            let [dx, dz] = [x - px, z - pz].map(i64::from);
            let distance = (dx * dx + dz * dz).isqrt() + 1;
            if distance <= 40 {
                break;
            }
            assert!(
                tick < 2 * TICKS_PER_SECOND,
                "{id:?} stuck at {px},{pz} going to {x},{z}"
            );
            let stride = distance.min(i64::from(STEP));
            sim.step(&[Move([
                (dx * stride / distance) as i16,
                0,
                (dz * stride / distance) as i16,
            ])])
            .unwrap();
        }
    }
}

#[test]
fn actor_walks_to_and_gathers_all_three_materials_in_every_repaired_region() {
    for (seed, x, z) in RESOURCE_CASES {
        let id = RegionId { seed, x, z };
        let bundle = generate_reachable(id).unwrap();
        assert!(bundle == generate_reachable(id).unwrap(), "{id:?} repeat");
        let nav = NavBake::bake(&bundle).unwrap();
        let original = generate(id).unwrap();
        assert_eq!(spawn_material_mask(&original.region), 0b011, "{id:?}");
        assert_eq!(spawn_material_mask(&bundle.region), 0b111, "{id:?}");
        let old_nav = NavBake::bake(&original).unwrap();
        assert_eq!(nav.cells, old_nav.cells);
        assert_eq!(nav.components, old_nav.components);
        // Exactly one interior splat changes. Comparing the entire region
        // after undoing it also covers all four seams, scatter and heights.
        let mut restored = bundle.region.clone();
        let edits: Vec<_> = restored
            .biome_weights
            .iter()
            .zip(&original.region.biome_weights)
            .enumerate()
            .filter_map(|(i, (a, b))| (a != b).then_some(i))
            .collect();
        let &[edit] = edits.as_slice() else {
            panic!("{id:?} edits {edits:?}")
        };
        assert!(
            [edit % nav.side, edit / nav.side]
                .iter()
                .all(|v| (1..nav.side - 1).contains(v))
        );
        restored.biome_weights[edit] = original.region.biome_weights[edit];
        assert!(restored == original.region, "{id:?} unrelated change");
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        let spacing = nav.spacing_mm as i32;
        let sample = |sim: &Simulation| {
            xz(sim.actor(0).unwrap()).map(|v| ((v + spacing / 2) / spacing) as usize)
        };
        let [sx, sz] = sample(&sim);
        let component = nav.components[sz * nav.side + sx];
        assert_ne!(component, 0, "{id:?}");
        assert_eq!(nav.components[edit], component, "{id:?}");
        for kind in [ItemKind::Reed, ItemKind::Clay, ItemKind::Ore] {
            let from = sample(&sim);
            let goal = (0..nav.cells.len())
                .filter(|&i| nav.components[i] == component)
                .map(|i| [i % nav.side, i / nav.side])
                .filter(|&[x, z]| {
                    [x, z].iter().all(|v| (1..nav.side - 1).contains(v))
                        && sim.material(PositionMm([x as i32 * spacing, 0, z as i32 * spacing]))
                            == kind
                })
                .min_by_key(|&[x, z]| x.abs_diff(from[0]) + z.abs_diff(from[1]))
                .unwrap_or_else(|| panic!("{id:?} missing {kind:?}"));
            let path = nav.find_path_mm(from, goal, nav.cells.len()).unwrap();
            follow_path(&mut sim, &path, id);
            assert_eq!(sample(&sim), goal, "{id:?}");
            assert_eq!(sim.material(sim.actor(0).unwrap()), kind);
            let before = sim.inventory(0).unwrap().items().len();
            for _ in 0..sim.task_ticks(0, Task::Gather).unwrap() {
                sim.step(&[Gather]).unwrap();
            }
            let items = sim.inventory(0).unwrap().items();
            assert_eq!(items.len(), before + 1, "{id:?}");
            assert_eq!(items[before].kind, kind, "{id:?}");
        }
    }
}

fn hold(world: &mut Atlas, task: Task) {
    let intent = match task {
        Task::Gather => Gather,
        Task::Craft(kind) => Craft(kind),
        Task::Barter { payment, wanted } => elnath_sim::RegionIntent::Barter { payment, wanted },
    };
    for _ in 0..world.region(HOME).unwrap().task_ticks(0, task).unwrap() {
        world.step(&[intent]).unwrap();
    }
}

fn walk(world: &mut Atlas, [dx, dz]: [i16; 2], ticks: usize) {
    for _ in 0..ticks {
        assert!(world.step(&[Move([dx, 0, dz])]).unwrap().is_empty());
    }
}

// Both plaza roads have reeds to the west and a cottage 6 m west, 6 m north.
fn craft_and_gift(world: &mut Atlas) -> (Item, Event) {
    let [x, z] = xz(world.whereabouts(0).unwrap().1);
    for _ in 0..300 {
        let sim = world.region(HOME).unwrap();
        if sim.material(sim.actor(0).unwrap()) == ItemKind::Reed {
            break;
        }
        walk(world, [-STEP, 0], 1);
    }
    let sim = world.region(HOME).unwrap();
    assert_eq!(sim.material(sim.actor(0).unwrap()), ItemKind::Reed);
    for _ in 0..4 {
        hold(world, Task::Gather);
    }
    let dx = x - 6000 - xz(world.whereabouts(0).unwrap().1)[0];
    walk(
        world,
        [STEP, 0],
        usize::try_from(dx / i32::from(STEP)).unwrap(),
    );
    walk(world, [0, -STEP], 28);
    for _ in 0..2 {
        hold(world, Task::Craft(ItemKind::WayfarerRation));
    }
    let sim = world.region(HOME).unwrap();
    let &[kept, given] = sim.inventory(0).unwrap().items() else {
        panic!("missing crafts")
    };
    assert_eq!([kept.kind, given.kind], [ItemKind::WayfarerRation; 2]);
    let gift = Event::ReceivedGift {
        from: 0,
        item: given,
    };
    assert_eq!(kept.provenance.unwrap().maker_id, 0);
    // Round the cottage corner and approach the first resident in reach.
    walk(world, [STEP, 0], 48);
    for _ in 0..100 {
        let sim = world.region(HOME).unwrap();
        if let Some(recipient) = sim
            .residents()
            .iter()
            .find(|r| sim.check(0, Gift(r.profile.id, 1)).is_ok())
        {
            world.step(&[Gift(recipient.profile.id, 1)]).unwrap();
            break;
        }
        walk(world, [0, -STEP], 1);
    }
    assert_eq!(
        world.region(HOME).unwrap().inventory(0).unwrap().items(),
        [kept]
    );
    let dz = z - xz(world.whereabouts(0).unwrap().1)[1];
    walk(
        world,
        [0, STEP],
        usize::try_from(dz / i32::from(STEP)).unwrap(),
    );
    assert!((xz(world.whereabouts(0).unwrap().1)[1] - z).abs() < 200);
    (kept, gift)
}

fn cross(world: &mut Atlas, to: RegionCoord) {
    let (from, position) = world.whereabouts(0).unwrap();
    let [dx, dz] = [0, 1].map(|i| (to[i] - from[i]) as i16 * STEP);
    // Give the capsule room to drift over slopes when turning along a seam.
    let [x, z] = xz(position);
    let inward = |p| {
        if p < 2000 {
            STEP
        } else if p > 126000 {
            -STEP
        } else {
            0
        }
    };
    let side = if dx == 0 {
        [inward(x), 0]
    } else {
        [0, inward(z)]
    };
    if side != [0, 0] {
        walk(world, side, 60);
    }
    for _ in 0..2400 {
        let crossings = world.step(&[Move([dx, 0, dz])]).unwrap();
        if !crossings.is_empty() {
            assert_eq!(
                crossings,
                [Crossing {
                    actor: 0,
                    from,
                    to,
                    outcome: Ok(())
                }]
            );
            return;
        }
    }
    panic!(
        "seed {} stuck at {:?} heading to {to:?}",
        world.seed(),
        world.whereabouts(0)
    );
}

fn measure(world: &Atlas, count: usize, limit_bytes: usize) -> Vec<u8> {
    let start = Instant::now();
    let digest = world.digest().unwrap();
    let hashing = start.elapsed();
    let start = Instant::now();
    let bytes = world.save().unwrap();
    let saving = start.elapsed();
    let start = Instant::now();
    let restored = Atlas::restore(generate, &bytes).unwrap();
    let loading = start.elapsed();
    println!(
        "seed={} regions={count} bytes={} digest={hashing:?} save={saving:?} restore={loading:?}",
        world.seed(),
        bytes.len()
    );
    assert!(
        bytes.len() <= limit_bytes,
        "{} bytes exceeds {limit_bytes}",
        bytes.len()
    );
    assert_eq!(restored.digest().unwrap(), digest);
    assert_eq!(restored.save().unwrap(), bytes);
    let save: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(save[0], digest);
    let regions = save[1]["regions"].as_array().unwrap();
    assert_eq!(regions.len(), count);
    if count > 0 {
        for pair in regions {
            let delta = pair[1].as_object().unwrap();
            assert!((4..=5).contains(&delta.len()));
            for key in ["region_hash", "tick", "residents", "events"] {
                assert!(delta.contains_key(key), "missing {key}");
            }
            for key in delta.keys() {
                assert!(
                    ["region_hash", "tick", "residents", "events", "market"]
                        .contains(&key.as_str()),
                    "unexpected {key}"
                );
            }
        }
        let coords: Vec<RegionCoord> = regions
            .iter()
            .map(|v| serde_json::from_value(v[0].clone()).unwrap())
            .collect();
        assert_eq!(coords, world.visited().collect::<Vec<_>>());
        assert!(coords.iter().flatten().all(|v| (-1..=1).contains(v)));
    }
    bytes
}

fn reject_damage(bytes: &[u8]) {
    for cut in [0, bytes.len() / 2, bytes.len() - 1] {
        assert_eq!(
            Atlas::restore(generate, &bytes[..cut]).err(),
            Some("Invalid atlas save")
        );
    }
    // Keep the JSON and field types valid so restore must check the digest.
    let mut save: Value = serde_json::from_slice(bytes).unwrap();
    save[1]["regions"][0][1]["region_hash"] = Value::String("0".repeat(64));
    let damaged = serde_json::to_vec(&save).unwrap();
    assert_eq!(
        Atlas::restore(generate, &damaged).err(),
        Some("Atlas digest mismatch")
    );
}

fn journey(seed: u64) {
    let mut world = Atlas::new(seed, 1, generate).unwrap();
    measure(&world, 0, FRESH_LIMIT_BYTES);
    let (kept, gift) = craft_and_gift(&mut world);
    cross(&mut world, WEST);
    for _ in 0..TICKS_PER_SECOND {
        world.step(&[]).unwrap();
    }
    let home = world.region(HOME).unwrap();
    let recipient = home
        .residents()
        .iter()
        .position(|r| r.routine.episodes.iter().any(|e| e.event == gift))
        .expect("gift memory before eviction");
    let memories = home.residents()[recipient].routine.episodes.clone();
    let save = world.save().unwrap();
    let before = world.digest().unwrap();
    world.unload_dormant();
    assert!(world.region(HOME).is_none());
    let evicted = world.save().unwrap();
    assert_eq!(evicted, save);
    assert_eq!(world.digest().unwrap(), before);
    let mut replay = Atlas::restore(generate, &evicted).unwrap();
    assert_eq!(replay.digest().unwrap(), before);
    assert_eq!(replay.save().unwrap(), save);
    for run in [&mut world, &mut replay] {
        assert_eq!(
            run.region(WEST).unwrap().inventory(0).unwrap().items(),
            [kept]
        );
        cross(run, HOME);
        let home = run.region(HOME).unwrap();
        assert_eq!(home.inventory(0).unwrap().items(), [kept]);
        assert_eq!(home.residents()[recipient].routine.episodes, memories);
        run.step(&[Gather]).unwrap();
    }
    assert_eq!(world.digest().unwrap(), replay.digest().unwrap());
    assert_eq!(world.save().unwrap(), replay.save().unwrap());
    for to in [
        WEST,
        [-1, -1],
        [0, -1],
        [1, -1],
        [1, 0],
        [1, 1],
        [0, 1],
        [-1, 1],
    ] {
        cross(&mut world, to);
    }
    // The last arrival must also simulate before we measure its delta.
    world.step(&[]).unwrap();
    assert_eq!(world.dormant_loaded(), 8);
    assert_eq!(world.status([-1, 1]), Some(RegionStatus::Active));
    let bytes = measure(&world, 9, EXPLORED_LIMIT_BYTES);
    reject_damage(&bytes);
    let digest = world.digest().unwrap();
    world.unload_dormant();
    assert_eq!(world.dormant_loaded(), 0);
    assert_eq!(world.digest().unwrap(), digest);
    assert_eq!(world.save().unwrap(), bytes);
}

#[test]
fn atlas_checkpoint_and_replay_seed_7() {
    journey(7)
}

#[test]
fn atlas_checkpoint_and_replay_seed_99() {
    journey(99)
}
