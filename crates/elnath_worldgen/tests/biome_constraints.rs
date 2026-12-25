//! 64-seed biome distribution, landmark slope/clearance constraints, dry-spawn
//! recovery and nav-mesh connectivity invariant checks.
use elnath_core::{PositionMm, RegionId, VerifiedBundle, WorldBundle};
use elnath_worldgen::{
    BiomeKind, BiomeProfile, ConstraintViolation, LandmarkConstraints, NavBake, NavCell,
    PERMILLE_SCALE, RegionGenerator, biome_profile, classify_biome, generate, generate_constrained,
    measure_region_biome, solve_dry_spawn, solve_landmark_constraints, solve_road_approaches,
    validate_landmarks, validate_landmarks_verified,
};
use std::{hint::black_box, thread, time::Instant};

/// Exact 64-seed sweep set matching `zero_drift.rs` and `elnath_sim::seed_sweep`.
const EDGE_SEEDS: [u64; 9] = [0, 1, 7, 8, 42, 99, u32::MAX as u64, u64::MAX - 1, u64::MAX];
const SWEEP_COUNT: usize = 64;
const SPREAD: u64 = 0x9E37_79B9_7F4A_7C15;
/// Two seeds of the 64-seed sweep whose home region is a flooded wilderness.
const FLOODED_SEEDS: [u64; 2] = [SPREAD.wrapping_mul(7), SPREAD.wrapping_mul(23)];

fn sweep_seeds() -> Vec<u64> {
    let spread = (1..).map(|i: u64| i.wrapping_mul(SPREAD));
    EDGE_SEEDS
        .into_iter()
        .chain(spread)
        .take(SWEEP_COUNT)
        .collect()
}

fn home(seed: u64) -> RegionId {
    RegionId { seed, x: 0, z: 0 }
}

#[test]
fn sixty_four_seed_biome_distribution_is_deterministic_and_balanced() {
    let seeds = sweep_seeds();
    assert_eq!(seeds.len(), SWEEP_COUNT);
    let mut counts = [0usize; 4];

    for &seed in &seeds {
        let kind = classify_biome(seed, 0, 0);
        assert_eq!(kind, classify_biome(seed, 0, 0));
        let profile = biome_profile(seed, 0, 0);
        assert_eq!(profile.kind, kind);
        assert_eq!(profile, BiomeProfile::for_region(home(seed)));
        assert!(profile.elevation.min_dry_mm > profile.elevation.water_level_mm);
        assert!(profile.elevation.baseline_mm >= profile.elevation.water_level_mm);
        assert!(profile.moisture.moisture_milli <= PERMILLE_SCALE);
        assert!(profile.moisture.mist_density_milli <= PERMILLE_SCALE);
        assert!(profile.moisture.water_affinity_milli <= PERMILLE_SCALE);
        assert!(
            profile.slope.max_landmark_slope_mm_per_step
                <= profile.slope.max_approach_slope_mm_per_step
        );
        assert!(
            profile.slope.max_approach_slope_mm_per_step
                <= profile.slope.max_walkable_slope_mm_per_step
        );
        assert!(profile.scatter.max_foliage_sites > 0);
        assert!(profile.scatter.max_prop_sites > 0);
        let idx = BiomeKind::ALL.iter().position(|&b| b == kind).unwrap();
        counts[idx] += 1;
    }

    for (biome, count) in BiomeKind::ALL.into_iter().zip(counts) {
        assert!(
            count >= 6,
            "biome {biome:?} underrepresented across 64 seeds: {counts:?}"
        );
    }

    // Spatial variation over a 5x5 region grid on seed 42 must cover all four biomes.
    let mut grid_counts = [0usize; 4];
    for z in -2..=2 {
        for x in -2..=2 {
            let kind = classify_biome(42, x, z);
            assert_eq!(kind, classify_biome(42, x, z));
            let idx = BiomeKind::ALL.iter().position(|&b| b == kind).unwrap();
            grid_counts[idx] += 1;
        }
    }
    for (biome, count) in BiomeKind::ALL.into_iter().zip(grid_counts) {
        assert!(
            count >= 2,
            "biome {biome:?} underrepresented across 5x5 grid: {grid_counts:?}"
        );
    }
}

#[test]
fn sixty_four_seeds_pass_landmark_slope_clearance_and_dry_spawn_invariants() {
    let seeds = sweep_seeds();
    let threads = thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let results: Vec<_> = thread::scope(|scope| {
        let handles: Vec<_> = seeds
            .chunks(seeds.len().div_ceil(threads))
            .map(|chunk| {
                scope.spawn(|| {
                    chunk
                        .iter()
                        .map(|&seed| {
                            let id = home(seed);
                            let constrained = generate_constrained(id)
                                .unwrap_or_else(|e| panic!("seed {seed}: {e}"));
                            let report = &constrained.validation;
                            assert!(
                                report.is_valid(),
                                "seed {seed} ({}) failed constraints: {:?}",
                                report.biome,
                                report.violations
                            );
                            // Spawn must always be dry, walkable and border-connected.
                            let region = &constrained.bundle.region;
                            let side = usize::from(region.side);
                            let [sx, sz] = constrained.spawn.cell;
                            let spawn_idx = sz * side + sx;
                            assert_eq!(
                                region.water_mm[spawn_idx], None,
                                "seed {seed}: flooded resolved spawn"
                            );
                            assert_eq!(
                                constrained.nav.cells[spawn_idx],
                                NavCell::Walkable,
                                "seed {seed}: unwalkable resolved spawn"
                            );
                            assert!(
                                constrained.spawn.border_connected,
                                "seed {seed}: spawn not connected to any border"
                            );

                            // Settled regions must connect all cottages, forges and road approaches.
                            if report.settled {
                                assert!(report.cottage_count > 0, "seed {seed}: no cottages");
                                assert!(report.forge_count > 0, "seed {seed}: no forges");
                                assert!(report.all_lots_connected, "seed {seed}: disconnected lot");
                                assert!(
                                    report.all_road_approaches_connected,
                                    "seed {seed}: disconnected road approach"
                                );
                                assert_eq!(report.max_plaza_slope_mm, 0, "seed {seed}");
                                assert_eq!(report.max_building_slope_mm, 0, "seed {seed}");
                                assert!(
                                    report.max_road_slope_mm
                                        <= constrained.biome.slope.max_approach_slope_mm_per_step,
                                    "seed {seed}: steep road"
                                );
                                assert!(
                                    report.min_building_gap_mm.unwrap()
                                        >= (constrained.biome.scatter.min_landmark_clearance_mm * 2)
                                            as i32,
                                    "seed {seed}: tight building clearance"
                                );
                            }

                            let metrics = measure_region_biome(region);
                            assert!(
                                metrics.within_scatter_budget,
                                "seed {seed}: scatter exceeded budget ({}/{}, {}/{})",
                                metrics.foliage_sites,
                                metrics.profile.scatter.max_foliage_sites,
                                metrics.prop_sites,
                                metrics.profile.scatter.max_prop_sites
                            );
                            (seed, report.settled, constrained.spawn.relocated)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect()
    });

    assert_eq!(results.len(), SWEEP_COUNT);
    let settled_count = results.iter().filter(|(_, settled, _)| *settled).count();
    let relocated_count = results.iter().filter(|(_, _, reloc)| *reloc).count();
    assert!(
        settled_count >= 50,
        "expected most seeds settled: {settled_count}"
    );
    assert!(
        relocated_count >= FLOODED_SEEDS.len(),
        "expected flooded wilderness seeds to relocate spawn: {relocated_count}"
    );
}

#[test]
fn flooded_wilderness_seeds_relocate_and_repair_to_strict_dry_spawn() {
    for seed in FLOODED_SEEDS {
        let id = home(seed);
        let bundle = generate(id).unwrap();
        let nav = NavBake::bake(&bundle).unwrap();
        let region = &bundle.region;
        let side = usize::from(region.side);
        let spacing = region.spacing_mm as usize;
        let [cx, _, cz] = region.settlement.centre.0;
        let raw_idx = (cz as usize / spacing) * side + (cx as usize / spacing);
        assert!(
            region.water_mm[raw_idx].is_some(),
            "seed {seed} fixture expected flooded raw centre"
        );

        let resolved = solve_dry_spawn(region, &nav).unwrap();
        assert!(resolved.relocated);
        assert!(resolved.displacement_mm > 0);
        assert!(resolved.border_connected);
        let new_idx = resolved.cell[1] * side + resolved.cell[0];
        assert_eq!(region.water_mm[new_idx], None);
        assert_eq!(nav.cells[new_idx], NavCell::Walkable);

        let constraints = LandmarkConstraints::for_biome(&BiomeProfile::for_region(id));
        assert!(validate_landmarks(&bundle, &nav, &constraints).is_valid());
        let strict = validate_landmarks(&bundle, &nav, &constraints.strict());
        assert!(!strict.is_valid());
        assert!(
            strict
                .violations
                .iter()
                .any(|v| matches!(v, ConstraintViolation::FloodedSpawn { .. }))
        );

        let mut repaired_region = region.clone();
        let summary = solve_landmark_constraints(&mut repaired_region, &constraints).unwrap();
        assert!(summary.spawn_relocated);
        assert!(summary.report.is_valid(), "{:?}", summary.report.violations);
        assert_eq!(repaired_region.settlement.centre, resolved.position);
    }
}

#[test]
fn multi_region_grids_and_cached_generator_preserve_digests_and_constraints() {
    let cached = RegionGenerator::default();
    for seed in [0, 7, 42, 99] {
        for z in -1..=1 {
            for x in -1..=1 {
                let id = RegionId { seed, x, z };
                let constrained = cached.generate_constrained(id).unwrap();
                let uncached = generate(id).unwrap();
                assert_eq!(
                    constrained.bundle.blake3, uncached.blake3,
                    "{id:?}: digest drifted from pinned generator"
                );
                assert!(
                    constrained.validation.is_valid(),
                    "{id:?}: {:?}",
                    constrained.validation.violations
                );
                let approaches =
                    solve_road_approaches(&constrained.bundle.region, &constrained.nav);
                assert_eq!(
                    approaches.len(),
                    constrained.bundle.region.settlement.roads.len()
                );
                for approach in approaches {
                    assert!(approach.dry, "{id:?} road {}", approach.road_index);
                    assert!(
                        approach.start_connected && approach.end_connected,
                        "{id:?} road {}",
                        approach.road_index
                    );
                }
            }
        }
    }
}

#[test]
fn validator_catches_road_scatter_clearance_and_tampered_inputs() {
    let bundle = generate(home(42)).unwrap();
    let nav = NavBake::bake(&bundle).unwrap();
    let constraints = LandmarkConstraints::default();

    // Tampered bundle fails closed.
    let mut tampered = bundle.clone();
    tampered.region.heights_mm[0] += 1;
    let bad_bundle = validate_landmarks(&tampered, &nav, &constraints);
    assert_eq!(
        bad_bundle.violations,
        vec![ConstraintViolation::InvalidBundle]
    );

    // Mismatched nav bake fails closed.
    let other_bundle = generate(home(7)).unwrap();
    let other_nav = NavBake::bake(&other_bundle).unwrap();
    let bad_nav = validate_landmarks(&bundle, &other_nav, &constraints);
    assert_eq!(
        bad_nav.violations,
        vec![ConstraintViolation::InvalidNavBake]
    );

    // Inject scatter inside a building and steep road slope; solver repairs both.
    let mut region = bundle.region.clone();
    let b0 = region.settlement.buildings[0].base;
    region.scatter[0].foliage_sites.push(b0);
    let road = &region.settlement.roads[0];
    let side = usize::from(region.side);
    let spacing = region.spacing_mm as usize;
    let rx = road.centre.0[0] as usize / spacing;
    let rz = road.centre.0[2] as usize / spacing;
    region.heights_mm[rz * side + rx] += 1_800;

    let broken = WorldBundle::new(region.clone()).unwrap();
    let broken_nav = NavBake::bake(&broken).unwrap();
    let broken_report = validate_landmarks(&broken, &broken_nav, &constraints);
    assert!(!broken_report.is_valid());
    assert!(
        broken_report
            .violations
            .iter()
            .any(|v| matches!(v, ConstraintViolation::RoadSlopeExceeded { .. }))
    );
    assert!(
        broken_report
            .violations
            .iter()
            .any(|v| matches!(v, ConstraintViolation::ScatterClearanceViolation { .. }))
    );

    let repaired = solve_landmark_constraints(&mut region, &constraints).unwrap();
    assert!(repaired.cells_graded > 0);
    assert!(repaired.scatter_pruned >= 1);
    assert!(
        repaired.report.is_valid(),
        "{:?}",
        repaired.report.violations
    );

    // Building overlap detection.
    let mut overlap = bundle.region.clone();
    overlap.settlement.buildings[1].base = PositionMm(overlap.settlement.buildings[0].base.0);
    let overlap_bundle = WorldBundle::new(overlap).unwrap();
    let overlap_nav = NavBake::bake(&overlap_bundle).unwrap();
    let overlap_report = validate_landmarks(&overlap_bundle, &overlap_nav, &constraints);
    assert!(
        overlap_report
            .violations
            .iter()
            .any(|v| matches!(v, ConstraintViolation::BuildingClearanceViolation { .. }))
    );
}

/// Opt-in release timing benchmark for biome classification, landmark
/// validation and constrained generation on the six pinned profile seeds.
#[test]
#[ignore = "opt-in wall-clock profile, run with --release --nocapture"]
fn profile_biome_and_constraints() {
    const SEEDS: [u64; 6] = [0, 5, 8, 42, 99, 1337];
    const REPEATS: usize = 101;
    const FAST_CALLS: usize = 64;

    fn time_ms<T>(calls: usize, mut f: impl FnMut() -> T) -> Vec<f64> {
        let mut one = || {
            let start = Instant::now();
            for _ in 0..calls {
                black_box(f());
            }
            start.elapsed().as_secs_f64() * 1e3 / calls as f64
        };
        for _ in 0..REPEATS / 10 {
            one();
        }
        (0..REPEATS).map(|_| one()).collect()
    }

    fn show(name: &str, mut ms: Vec<f64>) {
        ms.sort_unstable_by(f64::total_cmp);
        let rank = |p: usize| ms[(ms.len() * p).div_ceil(100) - 1];
        println!("{name:<24} p50={:.4} ms  p95={:.4} ms", rank(50), rank(95));
    }

    let mut pooled_biome = Vec::new();
    let mut pooled_validate = Vec::new();
    let mut pooled_dry_spawn = Vec::new();
    let mut pooled_constrained_uncached = Vec::new();
    let mut pooled_constrained_cached = Vec::new();
    let cached = RegionGenerator::default();

    for seed in SEEDS {
        let id = home(seed);
        let bundle = VerifiedBundle::new(generate(id).unwrap()).unwrap();
        let nav = NavBake::bake_verified(&bundle).unwrap();
        let profile = BiomeProfile::for_region(id);
        let constraints = LandmarkConstraints::for_biome(&profile);
        let _ = cached.generate(id).unwrap();

        pooled_biome.extend(time_ms(FAST_CALLS, || biome_profile(seed, 0, 0)));
        pooled_dry_spawn.extend(time_ms(FAST_CALLS, || {
            solve_dry_spawn(&bundle.region, &nav)
        }));
        pooled_validate.extend(time_ms(FAST_CALLS, || {
            validate_landmarks_verified(&bundle, &nav, &constraints)
        }));
        pooled_constrained_uncached.extend(time_ms(1, || generate_constrained(id).unwrap()));
        pooled_constrained_cached.extend(time_ms(1, || cached.generate_constrained(id).unwrap()));
    }

    show("biome_profile", pooled_biome);
    show("solve_dry_spawn", pooled_dry_spawn);
    show("validate_landmarks", pooled_validate);
    show("constrained_uncached", pooled_constrained_uncached);
    show("constrained_cached", pooled_constrained_cached);
}
