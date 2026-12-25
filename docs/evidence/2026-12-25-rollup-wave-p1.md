# Wave P1 Rollup (`P1-A` + `P1-B` + `P1-C` + `P1-D`): Specialization, Skill Forge, Mastery Craft Sessions, and Simultaneous Combat Resolver

- Date: 2026-12-25 JST
- Tested commit: `e22069518593298f1483d8375bf32ccf087f0168`
- Base: `origin/main` at `319b8ce9e0eea1766a410e45ac8e1362411ab832`
- Host: Windows 11 x86_64 (CPU-only, debug assertions enabled; `RUSTC_WRAPPER=""`, `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

## Constituent Accepted Slices

1. **Wave P1-A (`origin/feat/wave-p1a-specialization` @ `295bb8a25b79e484e090b3aac2a5048ed48decd0`)**: `crates/elnath_core/src/specialization.rs`, `pub mod specialization;` in `crates/elnath_core/src/lib.rs`, `MAX_CLASS_TIER = 10` in `crates/elnath_core/src/registry.rs`, and [slice evidence](2026-12-25-wave-p1a-specialization.md).
2. **Wave P1-B (`origin/feat/wave-p1b-skill-forge` @ `70af8ae7f2ad741285d86d78470c4546832d88aa`)**: `crates/elnath_core/src/skill_forge.rs`, `pub mod skill_forge;` in `crates/elnath_core/src/lib.rs`, and [slice evidence](2026-12-25-wave-p1b-skill-forge.md).
3. **Wave P1-C (`origin/feat/wave-p1c-craft-session` @ `2ac111cf1a8fee37fd8aa9f20f1fb4f9b9546425`)**: `crates/elnath_core/src/craft_session.rs`, `pub mod craft_session;` in `crates/elnath_core/src/lib.rs`, and [slice evidence](2026-12-25-wave-p1c-craft-session.md).
4. **Wave P1-D (`origin/feat/wave-p1d-combat-resolver` @ `d162ea146b41e589316a20e3bb2ea7bc0e5237a5`)**: `crates/elnath_sim/src/combat.rs`, `pub mod combat;` in `crates/elnath_sim/src/lib.rs`, and [slice evidence](2026-12-25-wave-p1d-combat-resolver.md).

## Commands

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked --workspace --exclude elnath_client --all-targets -- -D warnings` | pass (exit 0, 0 warnings) | 0 | `elnath_client` excluded (headless CPU gate) |
| `cargo test --locked --workspace --exclude elnath_client -- --test-threads=4` | 659 (across 71 targets; 0 doc-tests) | 0 | 29 pre-existing ignored (11 `elnath_net`, 15 `elnath_sim`, 3 `elnath_worldgen`: live PostgreSQL, opt-in release profiles, long soaks) |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/test_architecture_map.py` | 8 | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py` | pass (exit 0; 136 runtime files scanned, 179 pre-existing baseline findings, 0 new) | 0 | 11 test-only files skipped by linter |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_core/src/specialization.rs crates/elnath_core/src/skill_forge.rs crates/elnath_core/src/craft_session.rs crates/elnath_core/src/registry.rs crates/elnath_sim/src/combat.rs` | pass (exit 0; 5 files, 0 findings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 896 crates, 42 assets, 0 errors) | 0 | 0 |
| `python -I -B tools/audit_save_compat.py --check-repo` | pass (exit 0; Protocol 10, 0 errors) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

### Per-Crate Headless Test Breakdown (`cargo test --locked --workspace --exclude elnath_client -- --test-threads=4`)

| Crate | Targets | Passed | Failed | Ignored | Wave P1 Module Coverage |
|---|---:|---:|---:|---:|---|
| `elnath_core` | 2 (lib + doc-tests) | 84 | 0 | 0 | 14 `specialization::tests` (10 unit + 4 `proptest!`), 11 `skill_forge::tests` (8 unit incl. exhaustive 12,096 combinations + 3 `proptest!`), 18 `craft_session::tests` (14 unit + 4 `proptest!`), plus 41 pre-existing Gate 0B/core tests |
| `elnath_sim` | 27 (3 unit + 23 integration + doc-tests) | 330 | 0 | 15 | 19 `combat::tests` (16 unit incl. 0-alloc `CombatScratch` checks + 3 `proptest!`), plus 311 pre-existing simulation/atlas/expedition/race tests |
| `elnath_net` | 31 (3 unit + 27 integration + doc-tests) | 185 | 0 | 11 | All Protocol 10 handshake `rules_digest`, seat token, revocation, persistence, convergence, race model-check, and stress tests |
| `elnath_worldgen` | 11 (2 unit + 8 integration + doc-tests) | 60 | 0 | 3 | All biome, landmark constraint, nav bake, LOD, prefetch, and zero-drift digest tests |
| **Total** | **71** | **659** | **0** | **29** | **62 new Wave P1 unit/`proptest!` tests + 597 existing headless tests** |

## Integration & Index Summary

- Integrated all four pure-integer, zero-float Wave P1 modules cleanly onto latest `origin/main` (`319b8ce9e0eea1766a410e45ac8e1362411ab832`) with zero regressions to `origin/main` files (including `docs/BACKLOG.md` Wave 7 entries and `AGENTS.md`).
- Preserved `RulesRegistry::builtin_rules_digest()`, Protocol 10 wire compatibility, and byte-identical legacy `248fc13` Region/Atlas saves (`MAX_CLASS_TIER` widened from `4` to `10` without altering built-in registry data).
- Updated all four mandatory project indexes: regenerated `docs/ARCHITECTURE_MAP.md` (`--check` current) and recorded `specialization`, `skill_forge`, `craft_session`, and `combat` with accurate **Tests only** status in `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, and `docs/BACKLOG.md`.

## Callers checked

None in shipped binaries yet — `elnath_core::specialization`, `elnath_core::skill_forge`, `elnath_core::craft_session`, and `elnath_sim::combat` are pure-integer library engines verified by unit and `proptest!` suites (**Tests only**). All 597 pre-existing headless workspace tests across `elnath_core`, `elnath_sim`, `elnath_net`, and `elnath_worldgen` were re-run on the integrated tree and passed with zero regressions.

## Limitations

- `elnath_client` was excluded from this headless CPU rollup gate (`--exclude elnath_client`), as no client source, shader, avatar, or asset files were modified.
- The 29 pre-existing `#[ignore]` tests (live PostgreSQL 18.7 tests, opt-in release timing profiles, 64-seed/365-day soaks), release benchmarks, hidden Vulkan GPU suites, and human playtesting were not run.
- Runtime wiring of `specialization`, `skill_forge`, `craft_session`, and `combat` into `Simulation::step`, `elnath_net`, and `elnath_client` remains deferred to Wave P2.
- `python -I -B tools/audit_privacy.py` is run immediately after committing this evidence file to confirm 0 findings across all tracked files including this report.
