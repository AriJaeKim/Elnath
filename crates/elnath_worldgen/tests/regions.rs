use elnath_core::{BuildingKind, Memory, NpcId, RegionId, WorldBundle};
use elnath_worldgen::generate;
use std::process::Command;

const ID: RegionId = RegionId {
    seed: 42,
    x: -1,
    z: 0,
};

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
    let east = generate(RegionId { x: 0, ..ID }).unwrap().region;
    let south = generate(RegionId { z: 1, ..ID }).unwrap().region;
    let origin = generate(ID).unwrap().region;
    let n = usize::from(origin.side);
    for i in 0..n {
        for (other, a, b) in [(&east, i * n + n - 1, i * n), (&south, n * (n - 1) + i, i)] {
            assert_eq!(origin.heights_mm[a], other.heights_mm[b]);
            assert_eq!(origin.biome_weights[a], other.biome_weights[b]);
        }
    }
}

#[test]
fn lots_are_grounded_populated_and_forbidden_neighbours_are_absent() {
    for seed in [0, 42, u64::MAX] {
        let r = generate(RegionId { seed, ..ID }).unwrap().region;
        assert!(r.biome_weights.iter().any(|v| *v != r.biome_weights[0]));
        let buildings = &r.settlement.buildings;
        assert_eq!(buildings.len(), 9);
        for (i, b) in buildings.iter().enumerate() {
            assert_eq!(b.id.region, r.id);
            assert_eq!(usize::from(b.id.slot), i);
            assert_eq!(b.resident.id, NpcId::Resident(b.id));
            assert_eq!(b.resident.memories, [Memory::Settled(b.id)]);
            let [x, y, z] = b.base.0;
            let cell = |mm: i32| mm as usize / r.spacing_mm as usize;
            assert_eq!(r.heights_mm[cell(z) * usize::from(r.side) + cell(x)], y);
            assert!(b.size_mm.iter().all(|&d| (3000..=7000).contains(&d)));
            if b.kind == BuildingKind::Forge {
                if i % 3 != 0 {
                    assert_ne!(buildings[i - 1].kind, b.kind);
                }
                if i >= 3 {
                    assert_ne!(buildings[i - 3].kind, b.kind);
                }
            }
        }
    }
}
