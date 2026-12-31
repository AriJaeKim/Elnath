# Plant harvest pressure, solo forecasts and wildlife warnings

- Date: 2026-12-31 to 2027-01-01 JST
- Tested commit: 0b68304ce47b6e654ed339dc3a9b9ab4c874791b
- Base: origin/main at fb5d79a1a05b185cb737a0cf6d57431eacc25db9
- Host: Windows x86_64, Intel Core i7-11370H, unoptimized test profile

## Commands

Cargo used `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_BUILD_JOBS=2` and `CARGO_INCREMENTAL=0`. The architecture map was regenerated before committing. Checks below ran on the implementation commit.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass | 0 | 0 |
| `cargo clippy -p elnath_sim --all-targets -- -D warnings` | pass | 0 | 0 |
| `cargo test -p elnath_sim` | 619 (35 harness summaries) | 0 | 21 ignored by default (opt-in profiles, sweeps and extended runs) |
| `cargo test -p elnath_client wilds` | 16 (15 panel tests and one scenery test) | 0 | 0 ignored, 1,574 filtered out by the requested name filter |
| `python -I -B tools/generate_architecture_map.py --check` | current | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | zero findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/audit_save_compat.py --check-repo` | pass | 0 | 0 |
| `git diff --check fb5d79a1a05b185cb737a0cf6d57431eacc25db9..HEAD` | pass | 0 | 0 |

## Callers checked

- `Simulation::step_with_decisions` consumes completed gathers from `Crafter::work`, instant forage from `melee::apply` and `Crafter::forage_harvest`, and tea picking from `plots::apply`. Only successful reed and tea harvests reach `wilds::record_gather`. The tests cover cancelled gathers, refused forage, plot care, unripe and ripe tea, `Simulation::restore` and `wilds::midnight_days`.
- `Simulation::wilds_tonight` uses `wilds_gather_affects_flora` with `Simulation::actor` and `Simulation::material`. The simulation tests compare forecasts against midnight after gathering on grass, dirt and rock. The existing forecast grid also covers saturation, rollover and dormancy.
- In `crates/elnath_client/src/live/panels/wilds.rs`, `refresh` includes the current ground's effect in `ForecastKey` for `RefreshCache::tonight`. `NextGather::of` still handles task timing and refusal. Panel tests exercise the loss cue, late and blocked gathers, cache invalidation and online hiding using a real reed harvest.
- `WildlifePack::step` and `WildlifeMember::step` restart Warning when the target changes. The regression checks the original charge boundary, restore during the replacement warning, and charge after the full new interval.

## Performance and coding practices

The earlier baseline measured zero allocations across 33 pack steps. The same allocation regression still passes, as do the 36 replacement warning steps and warmed HUD refresh with zero allocations. The forecast reads one ground sample for its cache key. No new collection, dependency, serialized field or simulation authority was introduced.

## Limitations

Ore and clay have no mineral stock channel. Historical replays involving the corrected actions can produce different outcomes and digests. Schema checks and simulation restores passed. Cross-version playback, desktop/terminal interchange, GPU runs, human playtesting and the workspace-wide suite were not run. Independent review and CI remain pending.

## Rebase Provenance (2027-01-01 JST)

- Rebased cleanly onto `origin/main` `f903d64e3713e361ffb51e74fe56c46251d4bd03` (after PR #242 `f903d64e`).
- Conflict resolution touched `docs/ARCHITECTURE_MAP.md` (regenerated via `python -I -B tools/generate_architecture_map.py`) only.
- Rebased Commit 1: `51e8b814ddbbc9cb45068e08f66899c47d9d4e78`.
- All six PR-owned Rust files (`crates/elnath_client/src/live/panels/wilds.rs`, `crates/elnath_sim/src/ecology.rs`, `crates/elnath_sim/src/pve.rs`, `crates/elnath_sim/src/simulation/melee.rs`, `crates/elnath_sim/src/simulation/step.rs`, `crates/elnath_sim/src/simulation/wilds.rs`) are bit-identical to tested pre-rebase Commit 1 `0b68304c` (619 `elnath_sim` + 16 `elnath_client wilds` passed); combined headless CI against `f903d64e3713e361ffb51e74fe56c46251d4bd03` is pending on this rebased HEAD.
- Re-verified `cargo fmt --all -- --check`, `generate_architecture_map.py --check`, `audit_privacy.py` (0 findings), `git diff --check`, and UTF-8 BOM-free encoding.
