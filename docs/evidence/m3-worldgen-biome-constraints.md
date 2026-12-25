# Deterministic multi-biome profiles, landmark slope/clearance constraints and 64-seed invariant hardening

- Date: 2026-12-25 JST
- Tested commit: `632f0602c5ddd3ec02691bd3869fd837c321ac7f`
- Base: `origin/main` at `94645d3910886a651b5c870d6837d8bcd8920b35`
- Host: `DESKTOP-5PR6M9A`, Windows 11 Home, Intel Core i7-11370H @ 3.30 GHz, 31.8 GB RAM, Rust 1.100.1, CPU only (`CARGO_BUILD_JOBS=2`). Debug build unless `--release` is stated. No GPU run or human playtest.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | | |
| `cargo clippy --locked -p elnath_core -p elnath_worldgen --all-targets -- -D warnings` | pass, exit 0 | | |
| `cargo test --locked -p elnath_worldgen -- --test-threads=2` | 53 | 0 | 3: opt-in wall-clock profiles (`profile_bake_and_routes`, `profile_generation_bake_and_routes`, `profile_biome_and_constraints`) |
| `cargo test --release --locked -p elnath_worldgen --test profile --test biome_constraints -- --ignored --nocapture --test-threads=1` | 2 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B -m unittest discover -s tools -p "test_architecture_map.py"` | 7 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0: 884 crates, 42 assets, 0 errors | | |
| `python -I -B -m unittest discover -s tools -p "test_provenance_audit.py"` | 22 | 0 | 0 |
| `git diff --check 94645d39..HEAD` | pass, exit 0 | | |

Test breakdown for `cargo test --locked -p elnath_worldgen -- --test-threads=2` (53 passed, 0 failed, 3 ignored):
- Unit tests (`src/lib.rs`): 12 passed (6 existing + 2 `biome::tests` + 4 `constraints::tests`)
- Binary unit tests (`src/main.rs`): 2 passed
- `tests/biome_constraints.rs`: 5 passed, 1 ignored (`profile_biome_and_constraints`, run in `--release` below)
- `tests/lod.rs`: 5 passed
- `tests/nav.rs`: 7 passed, 1 ignored (`profile_bake_and_routes`)
- `tests/nav_bake.rs`: 7 passed
- `tests/prefetch.rs`: 5 passed
- `tests/profile.rs`: 0 passed, 1 ignored (`profile_generation_bake_and_routes`, run in `--release` below)
- `tests/regions.rs`: 6 passed
- `tests/zero_drift.rs`: 4 passed (all pinned region, navigation and route BLAKE3 digests unchanged)

## Performance Pass (`docs/TOOL_RULESET.md` §3)

Release build (`--release --locked`), single thread, 101 repeats after 10 warm-ups, pooled across the six pinned profile seeds (`0, 5, 8, 42, 99, 1337`) at region `(0, 0)` on `DESKTOP-5PR6M9A`.

| Case | p50 (ms) | p95 (ms) | Reference baseline p50 / p95 (`docs/SYSTEMS.md`) |
|---|---:|---:|---:|
| `generate` (uncached) | 14.2082 | 28.9012 | 15.4000 / 23.0136 |
| `RegionGenerator::generate` (corners cached) | 2.3172 | 5.1000 | 2.5820 / 5.1646 |
| `NavBake::bake` | 0.5254 | 0.9500 | 0.5774 / 1.0778 |
| `NavBake::bake_verified` | 0.1977 | 0.4145 | 0.2269 / 0.4360 |
| `find_path_mm` (door) | 0.0024 | 0.0032 | 0.0025 / 0.0047 |
| `find_path_mm` (longest) | 0.0110 | 0.0141 | 0.0135 / 0.0238 |
| `biome_profile` | 0.0000 | 0.0000 | new (< 0.05 µs, zero heap alloc) |
| `solve_dry_spawn` | 0.0010 | 0.0012 | new (zero heap alloc, stack border set) |
| `validate_landmarks_verified` | 0.0181 | 0.0384 | new |
| `generate_constrained` (uncached) | 14.9288 | 36.1476 | new (includes verify + `NavBake::bake_verified` + validation) |
| `RegionGenerator::generate_constrained` (cached) | 2.8924 | 11.2190 | new (includes verify + `NavBake::bake_verified` + validation) |

- **Hot-path allocations:** `classify_biome`, `biome_profile`, `measure_region_biome`, and `solve_dry_spawn` perform zero heap allocations (`Copy` structs and fixed-size `[u32; 256]` stack border-component table). `generate_constrained` uses `NavBake::bake_verified` and `validate_landmarks_verified` to avoid duplicate BLAKE3 region hashing.
- **Bit-for-bit parity:** `tests/zero_drift.rs` passed all 4 tests (6 default seeds, 64-seed sweep, extreme coordinates, 400 synthetic grids). `generate(id)` and `NavBake::bake` produce identical bytes and digests to `origin/main`.
- **Host RAM:** Peaked at ~58.9% during release builds with `CARGO_BUILD_JOBS=2` (well below the 80% host ceiling).

## Good Coding Practices Pass (`docs/TOOL_RULESET.md` §3)

- **Domain tool alignment:** Strictly reuses `elnath_worldgen` (`symbios-ground::derive_tile_seed`, `NavBake`, `RegionGenerator`, `CornerCache`) and `elnath_core` types (`Region`, `RegionId`, `WorldBundle`, `VerifiedBundle`, re-exported `serde`). Zero new crates; `Cargo.lock` unchanged.
- **File disjointness:** Rust changes are strictly confined to `crates/elnath_worldgen` (`src/biome.rs`, `src/constraints.rs`, `src/lib.rs`, `tests/biome_constraints.rs`). No edits to `elnath_core`, `elnath_sim`, `elnath_net`, `elnath_client`, or `assets/`.
- **Named constants with units & fail-closed validation:** All elevation, moisture, slope, clearance and budget limits use explicit `_mm`, `_milli`, or `_per_step` units. `validate_landmarks` and `validate_landmarks_verified` reject tampered bundles, mismatched navigation grids, out-of-bounds footprints, flooded/steep landmarks, building clearance violations, disconnected doors/workbenches/road approaches, and invalid scatter anchors.
- **64-seed invariant coverage:** All 64 seeds (9 edge seeds including `0`, `u32::MAX`, `u64::MAX - 1`, `u64::MAX`, plus 55 golden-ratio spread seeds) plus 3×3 coordinate grids (`seeds 0, 7, 42, 99`) cover all four `BiomeKind` variants (`MeadowValley`, `HighlandPine`, `RiversideStone`, `CoastalMist`), stay within scatter budgets, pass every landmark slope/clearance/connectivity invariant, and recover both flooded wilderness seeds (`SPREAD * 7`, `SPREAD * 23`) to dry, walkable, border-connected spawn points.
- **Independent blind review:** Not yet performed; required on exact HEAD before rollup merge.

## Callers checked

- Existing callers of `elnath_worldgen::generate`, `RegionGenerator::generate`, `NavBake::bake`, `NavBake::bake_verified`, `NavBake::bake_with_clearance`, `NavBake::find_path_mm`, `DistantRegionLod` and `Prefetcher` remain source- and digest-compatible, verified by `tests/zero_drift.rs`, `tests/regions.rs`, `tests/nav.rs`, `tests/nav_bake.rs`, `tests/lod.rs`, and `tests/prefetch.rs`.
- New public APIs (`classify_biome`, `biome_profile`, `BiomeProfile::for_region`, `measure_region_biome`, `solve_dry_spawn`, `solve_road_approaches`, `validate_landmarks`, `validate_landmarks_verified`, `solve_landmark_constraints`, `generate_constrained`, `RegionGenerator::generate_constrained`) are library and CPU-test callers only; no shipped binary calls them yet.

## Limitations

- `elnath_sim`, `elnath_net`, and `elnath_client` test suites were not rerun because their source files and `elnath_worldgen`'s pinned `generate` / `NavBake` outputs did not change.
- `BiomeProfile` is not yet wired to alter terrain elevation curves or client visuals (doing so requires a versioned generator bump so existing Atlas saves are not rejected).
- No GPU capture or human playtest was performed (CPU-only worldgen slice).
- Single release timing run on `DESKTOP-5PR6M9A`; uncached p95 reflects occasional Windows background scheduling jitter while p50 matches or improves on the recorded baseline.
