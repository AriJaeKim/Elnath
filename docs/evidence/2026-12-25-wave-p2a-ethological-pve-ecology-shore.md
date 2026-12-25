# Wave P2-A: Ethological PvE, Trophic Ecology & Shore Water Depth (`P16`, `P47`, `P58`)

- Date: 2026-12-25 JST
- Tested commit: 78c40dc5c82d262ceb9c9c9fc1d511caea776672
- Base: `origin/main` at 319b8ce9e0eea1766a410e45ac8e1362411ab832
- Host: Windows 11, x86_64 CPU, debug build (`CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`). No GPU.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_sim --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_sim --lib pve -- --test-threads=4` | 10 | 0 | 0 |
| `cargo test --locked -p elnath_sim --lib ecology -- --test-threads=4` | 10 | 0 | 0 |
| `cargo test --locked -p elnath_sim --lib shore -- --test-threads=4` | 6 | 0 | 0 |
| `cargo test --locked -p elnath_sim --lib -- --test-threads=4` | 163 | 0 | 2: `glide::tests::hits_beyond_reach_stay_within_the_margin` and `terrain::tests::a_million_sweeps_match_rapier_bit_for_bit` (long `--release` sweeps) |
| `python -I -B tools/lint_hotpaths.py` | pass, exit 0 (0 new findings; 179 pre-existing across 134 files) | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_sim/src/pve.rs crates/elnath_sim/src/ecology.rs` | pass, exit 0 (0 findings across 2 files) | 0 | 0 |
| `git diff --check` | pass, exit 0 | 0 | 0 |

## Module Verification Summary

- **`crates/elnath_sim/src/pve.rs` (`P16`, 10 tests: 8 unit + 2 `proptest!`)**:
  - Verified pure-integer two-phase intention-movement state machine (`Calm`, `Alert`, `Warning`, `Flee`, `Charge`, `Recover`) with `Warning` telegraph strictly preceding every `Charge`.
  - Verified Ydenberg–Dill economic `fid_mm(threat_level, refuge_dist_mm, resource_value_bp)` monotonicity across threat, refuge distance, and resource value.
  - Verified `within_radius_mm` and `distance_mm` widen `abs_diff` (`u64`) to `u128` with `saturating_mul`/`saturating_add`, handling `i64::MIN`/`i64::MAX` coordinates without overflow or panic.
  - Verified state-intrinsic deserialization validation on `WildlifeStateDelta`, profile-dependent deserialization validation on `WildlifeMember`, and atomic profile-aware validation in `WildlifePack::apply_snapshot` (rejecting forged `{"state":"Charge"}` payloads and profile-violating snapshots without partial mutation).
  - Verified active `Charge` sanctuary cancellation explicitly looks up `delta.target_actor` in `perception` via two-actor regression coverage.
  - Verified `0 B` persistent delta for undisturbed `Calm` wildlife (`is_default()` / `skip_serializing_if` and snapshot pruning to `{}`).
  - Verified fixed-capacity perception (`MAX_PERCEIVED_ACTORS = 8`) and group-alarm propagation (`MAX_PACK_SIZE = 8`) with `0` heap allocations in `WildlifePack::step` (measured via `crate::heap::allocated`).
  - Verified `#[serde(deny_unknown_fields)]` rejection and bit-identical BLAKE3 digest determinism across replay.
- **`crates/elnath_sim/src/ecology.rs` (`P47`, 10 tests: 7 unit + 3 `proptest!`)**:
  - Verified exact `12 B` `#[repr(C)]`, `Copy` layout (`std::mem::size_of::<RegionEcology>() == 12`, `align_of == 4`) tracking `flora_bp`, `prey_bp`, `predator_bp`, `soil_bp`, and `last_updated_day`.
  - Verified bounded `O(1)` lazy wake catch-up using exact daily stepping with fixed-point, period-2, and zero-allocation Brent cycle detection up to `MAX_EXACT_STEPS` (`2_048`) plus fixed-point-preserving fallback for arbitrarily large wakes (`elapsed_days` up to `u32::MAX`).
  - Verified exact partition equivalence and daily-step parity including the `MeadowValley` discrete fixed-point counterexample (`(0, 0, 1, 8200)` with harvest `(10000, 10000, 0)` over `4_096` days retaining `predator_bp == 1`) plus randomized property tests across states, biomes, harvests, and partitions.
  - Verified `RegionEcology` deserialization enforces `<= CAPACITY_BP` on all four stock fields (rejecting `10_001` and `65_535`) alongside `#[serde(deny_unknown_fields)]` and deterministic round-trip.
  - Verified carrying-capacity stability across 1-day and 1,000-day wakes, over-harvest depletion and dormant recovery, zero overflow across `u32::MAX` elapsed days, and `0..=CAPACITY_BP` conservation bounds.
- **`crates/elnath_sim/src/shore.rs` (`P58`, 6 tests: 5 unit + 1 `proptest!` with 512 cases)**:
  - Verified `Shore::water_depth_mm(&self, at: [i32; 2]) -> i64` matches `Shore::submerged(at)` with 100% parity (`water_depth_mm(at) > 0 == submerged(at)`) across a 10,201-point dense grid, sub-millimetre shallow shorelines, 512 randomized cells, and extreme `i32::MIN`/`i32::MAX` coordinates and elevations with zero overflow.

## Performance & Good Coding Practices

- Zero floating-point operations, zero wall-clock reads, zero `HashMap`/`HashSet` usage, and zero `.unwrap()`/`.expect()` calls in runtime code (`tools/lint_hotpaths.py --strict` reports `0` findings on `pve.rs` and `ecology.rs`).
- Zero steady-state heap allocations in `WildlifePack::step` (asserted via `heap::allocated`) and `RegionEcology::advance_days`.
- `RegionEcology::advance_days` runs in strictly bounded `O(1)` iterations even for `u32::MAX` elapsed days, with `1`-step early exit at equilibrium and zero-allocation Brent cycle detection.
- Reuses `elnath_worldgen::BiomeKind` and `elnath_core::TICKS_PER_SECOND` without adding dependencies or duplicating types.
- Re-review on exact HEAD required before rollup merge.

## Callers checked

- `Shore::submerged` (called by `crates/elnath_sim/src/simulation/state.rs` and `Shore::dry_near`) now delegates directly to `self.water_depth_mm(at) > 0`; all existing `simulation::tests` and `shore::tests` pass unchanged.
- `elnath_sim::pve` and `elnath_sim::ecology` are new leaf modules with no live gameplay callers yet; callers will be wired in follow-on integration waves.

## Limitations

- This slice delivers leaf simulation modules (`pve.rs`, `ecology.rs`) and `Shore::water_depth_mm` without wiring into `simulation/step.rs`, `elnath_net`, or `elnath_client`.
- Integration tests outside `--lib` and `--release` long sweeps (`glide`, `terrain`) were not run in this slice.
- No GPU run and no human playtest were performed.
