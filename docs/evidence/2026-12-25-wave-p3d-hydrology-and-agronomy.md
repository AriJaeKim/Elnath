# Wave P3-D (Headless): Priority-Flood D8 Hydrology & 16 B Satoyama Tea Agronomy (`P63`, `P78`)

- Date: 2026-12-25 JST
- Tested commit: 90ecee984d13d2cbb2cc69007a05ef39de66a2d5
- Base: origin/main at 73069da36b764df9430135eb6602675066ce926f
- Host: Windows x86_64, CPU debug (`CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

## Commands

### Executed on `90ecee984d13d2cbb2cc69007a05ef39de66a2d5` (`crates/elnath_core/src/agronomy.rs` P2 fix)

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_core --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_core --lib agronomy -- --test-threads=4` | 14 | 0 | 0 (84 filtered out) |
| `cargo test --locked -p elnath_core -- --test-threads=4` | 98 | 0 | 0 (0 doc-tests) |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_core/src/agronomy.rs` | pass (exit 0; 0 findings across 1 runtime file) | 0 | 0 |

### Previously executed on `bcc7907dc37d6eb2075613d4cf64a4f4aff81724` (unchanged `elnath_worldgen` crate)

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo clippy --locked -p elnath_core -p elnath_worldgen --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_worldgen --lib hydrology -- --test-threads=4` | 11 | 0 | 0 (12 filtered out) |
| `cargo test --locked -p elnath_worldgen -- --test-threads=4` | 71 | 0 | 3 (opt-in wall-clock profile tests: `biome_constraints::profile_biome_and_constraints`, `nav::profile_bake_and_routes`, `profile::profile_generation_bake_and_routes`) |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_worldgen/src/hydrology.rs crates/elnath_core/src/agronomy.rs` | pass (exit 0; 0 findings across 2 files) | 0 | 0 |

### `elnath_worldgen` Per-Target Breakdown

- `src/lib.rs`: 23 passed, 0 failed, 0 ignored (includes 11 `hydrology::tests::*` unit and `proptest!` checks)
- `src/main.rs`: 2 passed, 0 failed, 0 ignored
- `tests/biome_constraints.rs`: 12 passed, 0 failed, 1 ignored (opt-in `--release` profile)
- `tests/lod.rs`: 5 passed, 0 failed, 0 ignored
- `tests/nav.rs`: 7 passed, 0 failed, 1 ignored (opt-in `--release` profile)
- `tests/nav_bake.rs`: 7 passed, 0 failed, 0 ignored
- `tests/prefetch.rs`: 5 passed, 0 failed, 0 ignored
- `tests/profile.rs`: 0 passed, 0 failed, 1 ignored (opt-in `--release` profile)
- `tests/regions.rs`: 6 passed, 0 failed, 0 ignored
- `tests/zero_drift.rs`: 4 passed, 0 failed, 0 ignored (all pinned v2 region/nav/route digests 100% unchanged)
- Doc-tests: 0 passed, 0 failed, 0 ignored

## Callers checked

- `crates/elnath_worldgen/src/hydrology.rs` (`HydrologyBake`, `FlowDir`, `HydrologyConfig`, `HydrologyError`, `WatermillSite`): new read-only leaf module exposed via `pub mod hydrology;` in `crates/elnath_worldgen/src/lib.rs`. No runtime simulation or client callers wired yet (kept disjoint for parallel wave rollup). Exercised by 8 unit tests (including `bakes_real_generated_region_without_altering_worldgen` against `generate(RegionId { seed: 42, x: -1, z: 0 })`, overflow-safe `is_boundary(usize::MAX, 1)`, and `checked_deserialization_rejects_corrupt_hydrology_bakes` validating `#[serde(try_from = "RawHydrologyBake")]` + `#[serde(deny_unknown_fields)]`) and 3 `proptest!` suites covering depression-filling monotonicity, exact D8 outflow conservation, flat-plain deterministic tie-breaking, Strahler confluence ordering, `i32::MIN`/`i32::MAX` overflow freedom, and watermill siting determinism. All existing `elnath_worldgen` suites (`zero_drift.rs`, `regions.rs`, `biome_constraints.rs`, `nav.rs`, `nav_bake.rs`, `lod.rs`, `prefetch.rs`) passed unchanged.
- `crates/elnath_core/src/agronomy.rs` (`TeaPlot`, `Cultivar`, `GrowthStage`, `TeaStyle`, `HarvestYield`, `AgronomyError`): new leaf module exposed via `pub mod agronomy;` in `crates/elnath_core/src/lib.rs`. No runtime simulation or client callers wired yet (kept disjoint for parallel wave rollup). Exercised by 9 unit tests and 5 `proptest!` suites covering exact 16-byte `#[repr(C)]` `Copy` layout (`cultivar` + `stage` packed into 1 byte alongside separate `half_shade_days` and `heavy_shade_days` counters), bit-for-bit partition equivalence (`advance_days(a); advance_days(b) == advance_days(a.saturating_add(b))` including the 12-day vs 12x1-day `Yabukita` counterexample and equivalence against explicit daily stepping), `O(1)`-bounded `u32::MAX`-day catch-up without overflow or crop death, zero neglect accumulation during dormancy on immature seedlings, separate half-shade vs heavy-shade exposure grading (14 days half-shade + `set_shade(7500)` stays `Kabusecha`), *kabuse*/*honzu* *tencha*/*gyokuro* quality/purity/L-theanine bonus over sun-grown *sencha*, harvestable-stage readiness validation (`TeaPlot::from_parts` and `TryFrom<RawTeaPlot>` reject `FlushReady` / `Overgrown` with `flush_readiness_bp < FLUSH_READY_THRESHOLD_BP` via `AgronomyError::HarvestableStageBelowReadiness`, with `proptest!` stage/readiness generation constrained accordingly), and checked `#[serde(try_from = "RawTeaPlot", into = "RawTeaPlot")]` + `#[serde(deny_unknown_fields)]` rejection.

## Performance & Good Coding Practices Pass

- Pure integer deterministic arithmetic throughout both modules (`i32`/`i64`/`u32`/`u64`/`u128`); zero floats, zero wall-clock calls, zero `HashMap`/`HashSet`, and zero non-test `.unwrap()`/`.expect()` (`lint_hotpaths.py --strict`: 0 findings).
- `HydrologyBake::bake` and `TryFrom<RawHydrologyBake>` enforce hard grid cell cap `MAX_HYDROLOGY_CELLS = 65_536`, checked dimension multiplication, consistent vector lengths, boundary/interior `FlowDir` invariants, topological acyclicity, and exact `flow_acc`/`strahler_order`/`watermill_scores` consistency; `is_boundary` uses saturating subtraction so `usize::MAX` coordinates never overflow; Priority-Flood visits each cell once in deterministic `(elev_mm, flood_dist, idx)` min-heap order; D8 steepest descent compares squared slopes in `u128` without overflow across the full `i32::MIN..=i32::MAX` span.
- `TeaPlot` is compile-time asserted to `size_of::<TeaPlot>() == 16` and `align_of::<TeaPlot>() == 4` (zero padding); `advance_days` runs exact composable single-day integer transitions until monotonic fixed-point convergence (bounded by `<= 130` steps) with an `O(1)` fast-forward for post-flush neglect across `0..=u32::MAX` elapsed days and zero heap allocations.
- `proptest.workspace = true` (already pinned in workspace `Cargo.toml` / `Cargo.lock`) was added to `[dev-dependencies]` of `crates/elnath_worldgen/Cargo.toml` (with the matching 1-line `elnath_worldgen` lock entry) so `hydrology.rs` runs real `proptest!` suites under `--locked`.

## Limitations

- Neither `hydrology` nor `agronomy` is wired into `elnath_sim`, `elnath_net`, or `elnath_client` yet (deferred to wave rollup for strict disjoint ownership).
- Shared documentation indexes (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were intentionally not edited on this slice and will be regenerated at rollup.
- No GPU rendering suite or human playtest was run (headless CPU-only libraries).
