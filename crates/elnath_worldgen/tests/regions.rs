use elnath_core::{BuildingKind, Memory, NpcId, PositionMm, Region, RegionId, WorldBundle, digest};
use elnath_worldgen::generate;
use std::collections::HashSet;
use std::process::Command;

const ID: RegionId = RegionId {
    seed: 42,
    x: -1,
    z: 0,
};

#[test]
fn replay_after_neighbour_generation_keeps_the_same_digest() {
    let first = generate(ID).unwrap();
    let neighbour = generate(RegionId { x: 0, ..ID }).unwrap();
    let replay = generate(ID).unwrap();
    assert_eq!(first.blake3, replay.blake3);
    assert_ne!(first.blake3, neighbour.blake3);
    assert_ne!(first.region.heights_mm, neighbour.region.heights_mm);
    let other_ids: HashSet<_> = neighbour
        .region
        .settlement
        .buildings
        .iter()
        .map(|b| b.resident.id)
        .collect();
    assert!(!other_ids.is_empty());
    assert!(
        first
            .region
            .settlement
            .buildings
            .iter()
            .all(|b| !other_ids.contains(&b.resident.id))
    );
}

#[test]
fn water_and_scatter_follow_the_final_terrain() {
    let mut bundle = generate(ID).unwrap();
    let r = &mut bundle.region;
    assert!(r.water_mm.iter().any(Option::is_some));
    for (&height, &surface) in r.heights_mm.iter().zip(&r.water_mm) {
        assert_eq!(surface, (height < 7000).then_some(7000));
    }
    let mut visited = HashSet::new();
    assert_eq!(r.scatter.len(), 4);
    for (channel, zone) in r.scatter.iter().enumerate() {
        assert_eq!(zone.biome as usize, channel);
        assert!(!zone.foliage_sites.is_empty());
        assert!(!zone.prop_sites.is_empty());
        for &PositionMm([x, y, z]) in zone.foliage_sites.iter().chain(&zone.prop_sites) {
            assert!(visited.insert((x, z)));
            let col = x as usize / r.spacing_mm as usize;
            let row = z as usize / r.spacing_mm as usize;
            let side = usize::from(r.side);
            assert!((1..side - 1).contains(&col) && (1..side - 1).contains(&row));
            let i = row * side + col;
            assert_eq!(r.heights_mm[i], y);
            assert_eq!(r.water_mm[i], None);
            assert!(r.biome_weights[i][channel] > 0);
            for building in &r.settlement.buildings {
                let [bx, _, bz] = building.base.0;
                assert!(
                    x.abs_diff(bx) > building.size_mm[0] / 2
                        || z.abs_diff(bz) > building.size_mm[2] / 2
                );
            }
        }
    }
    r.water_mm.pop();
    assert!(!WorldBundle::new(bundle.region).unwrap().verify());
}

#[test]
fn cli_matches_library_and_tampering_changes_digest() {
    let output = Command::new(env!("CARGO_BIN_EXE_elnath_worldgen"))
        .args(["42", "-1", "0"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut bundle: WorldBundle = serde_json::from_slice(&output.stdout).unwrap();
    assert!(bundle.verify());
    assert_eq!(bundle.blake3, digest(&bundle.region).unwrap());
    assert_eq!(bundle, generate(ID).unwrap());
    let other = generate(RegionId { seed: 43, ..ID }).unwrap();
    assert_ne!(bundle.region.heights_mm, other.region.heights_mm);
    assert_ne!(
        bundle.region.settlement.centre,
        other.region.settlement.centre
    );
    bundle.region.heights_mm[0] += 1;
    assert!(!bundle.verify());
}

#[test]
fn independent_regions_share_heights_and_biomes_on_both_axes() {
    for id in [
        ID,
        RegionId {
            seed: u64::MAX,
            x: i32::MIN,
            z: i32::MAX - 1,
        },
    ] {
        let east = generate(RegionId { x: id.x + 1, ..id }).unwrap().region;
        let south = generate(RegionId { z: id.z + 1, ..id }).unwrap().region;
        let origin = generate(id).unwrap().region;
        let n = usize::from(origin.side);
        for i in 0..n {
            for (other, a, b) in [(&east, i * n + n - 1, i * n), (&south, n * (n - 1) + i, i)] {
                assert_eq!(origin.heights_mm[a], other.heights_mm[b]);
                assert_eq!(origin.water_mm[a], other.water_mm[b]);
                assert_eq!(origin.biome_weights[a], other.biome_weights[b]);
            }
        }
    }
}

fn assert_dry_level(r: &Region, centre: PositionMm, size: [u32; 2]) {
    let [x, y, z] = centre.0;
    let samples = |mm: i32, span: u32| {
        let offset = span.div_ceil(2);
        (mm as u32 - offset) / r.spacing_mm..=(mm as u32 + offset).div_ceil(r.spacing_mm)
    };
    for row in samples(z, size[1]) {
        for col in samples(x, size[0]) {
            assert!(col < u32::from(r.side) && row < u32::from(r.side));
            let i = (row * u32::from(r.side) + col) as usize;
            assert_eq!(r.heights_mm[i], y);
            assert_eq!(r.water_mm[i], None);
        }
    }
}

#[test]
fn lots_are_grounded_populated_and_forbidden_neighbours_are_absent() {
    let mut ids = HashSet::new();
    for (seed, x, lots) in [(0, -1, 9), (42, -1, 9), (u64::MAX, -1, 4), (42, 0, 16)] {
        let r = generate(RegionId { seed, x, ..ID }).unwrap().region;
        assert!(r.biome_weights.iter().any(|v| *v != r.biome_weights[0]));
        let buildings = &r.settlement.buildings;
        let n = buildings.len().isqrt();
        assert_eq!(buildings.len(), lots);
        assert_eq!(buildings.len(), n * n);
        assert!(buildings.iter().any(|b| b.kind == BuildingKind::Forge));
        assert!(buildings.iter().any(|b| b.kind == BuildingKind::Cottage));
        let plaza = r.settlement.plaza.as_ref().unwrap();
        assert_eq!(r.settlement.centre, plaza.centre);
        assert_eq!(r.settlement.roads.len(), 2 * (n - 1));
        for paving in r.settlement.roads.iter().chain([plaza]) {
            assert_dry_level(&r, paving.centre, paving.size_xz_mm);
        }
        let mut names = HashSet::new();
        for (i, b) in buildings.iter().enumerate() {
            assert_eq!(b.id.region, r.id);
            assert_eq!(usize::from(b.id.slot), i);
            assert_eq!(b.resident.id, NpcId::Resident(b.id));
            assert_eq!(b.resident.memories, [Memory::Settled(b.id)]);
            let person = &b.resident;
            assert!(ids.insert(person.id));
            assert!(names.insert(&person.name));
            assert_eq!(person.home, b.id);
            assert!(buildings.iter().any(|other| other.id == person.workplace));
            assert_ne!(person.personality, person.secondary_trait);
            let record = serde_json::to_value(person).unwrap();
            for key in [
                "name",
                "personality",
                "secondary_trait",
                "background",
                "history",
                "motivation",
                "daily_drive",
            ] {
                assert!(!record[key].as_str().unwrap().trim().is_empty());
            }
            assert_dry_level(&r, b.base, [b.size_mm[0], b.size_mm[2]]);
            assert_eq!(
                b.layers.iter().map(|layer| layer.height_mm).sum::<u32>(),
                b.size_mm[1]
            );
            assert!(
                b.layers.last().unwrap().mesh.contains("roof")
                    || b.layers.last().unwrap().mesh.contains("gable")
            );
            let [x, y, z] = b.base.0;
            let cell = |mm: i32| mm as usize / r.spacing_mm as usize;
            assert_eq!(r.heights_mm[cell(z) * usize::from(r.side) + cell(x)], y);
            assert!(b.size_mm.iter().all(|&d| (3000..=7000).contains(&d)));
            if b.kind == BuildingKind::Forge {
                assert_eq!(b.layers[0].mesh, "smithy");
                if i % n != 0 {
                    assert_ne!(buildings[i - 1].kind, b.kind);
                }
                if i >= n {
                    assert_ne!(buildings[i - n].kind, b.kind);
                }
            }
        }
    }
}

#[test]
fn extreme_region_coordinates_repeat_and_share_their_seam() {
    for (seed, x, z) in [(0, i32::MIN, i32::MAX), (9999, i32::MAX - 1, i32::MIN)] {
        let id = RegionId { seed, x, z };
        let west = generate(id).unwrap();
        let east = generate(RegionId { x: x + 1, ..id }).unwrap();
        assert_eq!(west.blake3, generate(id).unwrap().blake3);
        assert!(west.verify() && east.verify());
        let side = usize::from(west.region.side);
        for row in 0..side {
            assert_eq!(
                west.region.heights_mm[(row + 1) * side - 1],
                east.region.heights_mm[row * side]
            );
        }
    }
}
