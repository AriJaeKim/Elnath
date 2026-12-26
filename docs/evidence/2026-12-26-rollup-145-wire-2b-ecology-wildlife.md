# Rollup PR #145: Wire 2B Ecology & Wildlife

- Date: 2026-12-26 JST
- Tested commit: `bb34dbf8f5c6cdf7d8e6953caa3926c31955f041` (the next commit adds only this file)
- Base: `origin/main` at `be88d90c11d812576fbecb6cf4a1f5418fc76b0a`
- Host: Windows x86_64, CPU-only debug/test profile (`-j 2`, headless, no GPU). Rust commands ran with `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_TEST_DEBUG=0` to save disk space.

## Merged slice

`origin/feat/wire-2b-ecology-and-wildlife` at `63e04b3245200348715f5022e13447186ea76a23`, merged `--no-ff` ([slice evidence](2026-12-26-wire-2b-ecology-and-wildlife.md)).

## Integration changes

1. **`simulation/step.rs`, `simulation.rs`:** kept the class, mastery, melee, plot and civic hooks already on `main` and added `wilds::record_gather`, `wilds::tick` and the active and dormant `wilds::midnight_days` calls.
2. **Tests that met new behaviour:**
   - `tests/progression.rs`: a gather now records flora pressure, so the region save is no longer empty afterwards. The test checks the zero-byte rule before the gather and exactly the pressure after it.
   - `panels/wilds.rs`: the test helper spliced a revision-only `living` field that canonical saves omit. It now uses `Atlas::enable_living` directly.
3. **Wildlife test hardening (`tests/wilds.rs`):** the sanctuary bystander is now nearer than the real threat, and a new test covers a charge aborting through `perceive` with a full actor window.
4. **Scene report order (`panels/wilds.rs`):** the panel root had the same shape as another unnamed panel, so identical runs could report different scene hashes. `introspect::tests::identical_runs_share_hashes_and_inspection_leaves_replay_unchanged` failed 4 of 7 runs. Naming the panel fixed it: 24 of 24 runs pass.
5. **Server stall on a region's first tick (`shore.rs`):** `Shore::dry_near` scanned and sorted the whole region on every call, and the wildlife spawn table calls it up to 16 times in one tick. That first tick took about 860 ms in a debug build, against under 0.1 ms on `main`. On a busy machine it outlasted the 3 s network timeout, and `restart_gift_process` lost its seat. With 18 copies running at once, about 25 of 36 runs failed, against 0 of 36 on `main`. The search now works outward and stops when the caller does, in the same order (`dry_points_match_a_full_sort_of_the_lattice`). The first tick takes about 70 ms in a debug build, and 36 of 36 runs pass.
6. **Locales:** restored `wilds-panel-header`, which every panel must define; the slice had dropped it. `wilds` has 12 keys per locale. Refreshed the two hashes in `assets/PROVENANCE.json` and the counts in `tools/test_audit_locales.py`.
7. **Indexes:** regenerated the architecture map and updated the feature catalog, systems list and backlog.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -j 6 --workspace --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -j 2 --no-fail-fast -p elnath_core` | 112 | 0 | 0 |
| `cargo test --locked -j 2 --no-fail-fast -p elnath_worldgen` | 71 | 0 | 3 `#[ignore]` |
| `cargo test --locked -j 2 --no-fail-fast -p elnath_sim` | 480 | 0 | 16 `#[ignore]` |
| `cargo test --locked -j 2 --no-fail-fast -p elnath_net` | 214 | 0 | 11 `#[ignore]` |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- panels::wilds dialogue::` | 20 | 0 | 866 filtered out |
| `elnath_client` test binary, all 886 tests in 16 `--exact` shards | 880 | 0 | 6 `#[ignore]` |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0) | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p <file>` for each of 24 `test_*.py` files | 393 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p test_textures.py`, in a temporary environment with Pillow | 4 | 0 | 0 |
| `python -I -B tools/audit_save_compat.py --check-repo --save-json crates/elnath_sim/tests/fixtures/248fc13-region.json --save-json crates/elnath_sim/tests/fixtures/248fc13-atlas.json` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

The `elnath_net` result is from a run by itself. An earlier run on this commit, alongside the other suites, had 213 passed and 1 failed: `a_store_that_never_answers_or_panics_leaves_the_repair_waiting` ran out of its 10 s limit. That test sleeps through about 300 polls and uses no simulation code. With the CPU overloaded on purpose it also fails on `main` (8 of 42 runs, and 12 of 42 here), so this change leaves it alone.

The four crate suites and the Python tool tests ran as separate concurrent processes. The client shards together cover every test that `--list` reports. A single `unittest discover` over all of `tools` reports one import error on a Python without Pillow, from `test_textures.py`; CI skips that file.

## Callers checked

- `Simulation::step` → `wilds::record_gather`, `wilds::tick`, `wilds::midnight_days`: `tests/wilds.rs` (10), `tests/living_seam.rs`, `tests/progression.rs`, `tests/sim_perf.rs`.
- `Simulation::fast_forward` → `wilds::midnight_days`: `active_and_fast_forward_ecology_match_after_30_days`.
- `WildlifeMember::perceive`: the two sanctuary tests and the actor-past-the-window test in `tests/wilds.rs`.
- `panels::wilds::{refresh, sync_wildlife_meshes}`: six panel tests, including zero steady-state heap allocations in `refresh`.
- `Speech` and `tools/audit_locales.py`: `dialogue::` tests and `tools/test_audit_locales.py`.
- `elnath_net` and `elnath_core` have no source changes; their suites passed.

## Performance and good coding practices

- **Performance:** the first living tick of a region costs about 70 ms in a debug build on this host, once per region and thread. Later ticks matched `main` (median 0.55 ms in both). A creature that needs a way around water builds a path map once, up to 45 ms in a debug build. Release timings: unknown. At `living_rev = 0` the wilds hooks return at once. The panel `refresh` allocates nothing in steady state (tested). Frame time and release-profile step time: unknown, not measured here.
- **Good coding practices:** clippy passes with warnings denied, and wildlife stepping stays inside the single simulation authority. The panel only reads simulation state.

## Limitations

- CPU-only headless tests. No GPU run, hidden or visible, and nobody has played it.
- Wildlife `Charge` deals 0 combat damage.
- The server spawns no `Who::Wildlife`. The placeholder animals appear in solo play only.
- `Shore::water_depth_mm` runs through `Shore::submerged`; no gameplay reads the depth value itself yet.
- Creatures away from home do not walk while their region is dormant.
- Region saves that hold wildlife or gather-pressure state use new fields. Builds from before this change reject unknown fields, so they cannot open those saves (read from the code, not run).
- Six living-world panels are live; `forge` and `duel` remain stubs.
- `a_store_that_never_answers_or_panics_leaves_the_repair_waiting` can time out on an overloaded machine, on `main` as well.
- The `shore.rs` change was made while integrating, after the slice's reviews, and has not been reviewed independently.

## Review & CodeQL Fix Verification

Tested code commit `4355aa92766c7cd9e4a37f90fbb409d37700e81a`. All checks below ran locally on CPU. The follow-up commit changes only this evidence file.

- At 1280 × 720, Wildlife sits at left 32 px, bottom 452 px, size 368 × 58 px. Craft ends at 449 px. Combat sits above the pack at right 8 px, bottom 231 px, size 368 × 84 px.
- `wildlife_craft_and_combat_fit_together_on_a_crowded_hud` uses the clearing and active forge fixtures in one Bevy layout. It checks visibility, nonempty bounds and separation of the three panels, the surrounding HUD plates, the clock event and resident memories in `en-US` and `ja-JP`.
- Replacing only `SALT_` with `MIX_` and `salt` with `domain_mix` in the previous head's simulation file reproduced the new file byte for byte. SplitMix64 constants and arithmetic are unchanged. The CodeQL result requires CI.
- `Shore::water_depth_mm` runs through `Shore::submerged`; no gameplay reads the depth value itself yet. The rollup reviews covered the earlier `Shore::dry_near` fix.

| Check | Result |
|---|---|
| `cargo test -j 2 -p elnath_sim --lib wilds` | 1 passed, 1 ignored by default |
| Simulation unit binary with `--ignored --exact simulation::wilds::tests::creatures_get_home_from_wherever_a_disturbance_leaves_them` | 1 passed |
| `cargo test -j 2 -p elnath_sim --test wilds` | 10 passed |
| Simulation unit binary with `pve::tests:: ecology::tests:: shore::tests:: --test-threads=1` | 27 passed |
| `cargo test -j 2 -p elnath_client --bin elnath_client -- panels::wilds panels::craft panels::combat` | 13 passed (7 Wildlife, 5 Craft, 1 Combat) |
| `cargo fmt --all -- --check` | exit 0 |
| `cargo clippy -j 2 -p elnath_sim -p elnath_client --bins --tests -- -D warnings` | exit 0 |
| `python -I -B tools/generate_architecture_map.py` and `python -I -B tools/generate_architecture_map.py --check` | both exited 0 |
| `python -I -B tools/audit_provenance.py` | 58 assets and 898 crates, 0 errors |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `git diff --check` | exit 0 |

52 distinct tests passed, 0 failed. Cargo requires the three client filters after `--`. The initial invocation without the separator stopped before running tests. CPU guard interruptions during compilation were retried. No GPU run, playtest or full workspace rerun for this follow-up.
