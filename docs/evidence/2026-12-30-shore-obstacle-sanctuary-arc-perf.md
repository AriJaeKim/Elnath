# Engine Stream 21: shore, sight line, sanctuary and story arc rework cuts

- Date: 2026-12-30 JST
- Tested commit: 65af4fa9e2b805ad7e31fc39bdeeab977c887865
- Base: main at 36a77987f6dd88c1c802405f3e9cc215c4ecc4f4
- Host: Windows 11, CPU only, debug, rustc 1.100.1

- All four Rust files are byte-identical to tested commit 65af4fa9 (passed/failed/skipped: elnath_sim 602/0/21, elnath_worldgen 107/0/6).
- Only the index docs were merged on d534d5e8, with ARCHITECTURE_MAP.md regenerated. Cargo was not rerun.

## Commands

Cargo ran with `CARGO_BUILD_JOBS=2` and `CARGO_INCREMENTAL=0`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_sim -p elnath_worldgen --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_sim -- --test-threads=2` | 602 | 0 | 21 ignored by the suite |
| `cargo test --locked -p elnath_worldgen -- --test-threads=2` | 107 | 0 | 6 ignored by the suite |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0, 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | 0 | 0 |
| `git diff --check origin/main` | pass, exit 0 | 0 | 0 |

## Callers checked

- `Shore::submerged`, called by `Shore::dry_near` and the arrival path. The `shore.rs` tests compare it with the independent `reference_submerged` inequality, including both sides of the rounding boundary.
- `Footprint::detour`, called by `Obstacles::waypoint`. A test compares it with the previous lazy form over 20,736 from and target pairs around one house. The route and navigation tests passed.
- `Sanctuary::contains`, called by `Simulation::in_sanctuary`. Tests compare it with a scan of every rectangle at fixed edges and over 512 random layouts.
- `ActiveArc::start` and `ActiveArc::validate`. A test counts one graph pass per start and checks the errors of rejected and cyclic graphs through start, validate and JSON decoding, and the precedence of the earlier checks.

## Limitations

- No timing or allocation measurement. No speedup is claimed.
- Shallow submerged ground was not misclassified before this change: the depth rounded up, so `depth > 0` already matched. The shore change only skips the division.
- `water_depth_mm` has no production caller and is marked as expected dead code outside tests.
- `detour` now tests all four corner-to-target sight lines up front, so a call with every corner blocked from the walker does more work than before.
- `Sanctuary` now holds four sorted coordinate lists derived from its rectangles. A point covered on both axes still scans them.
- `advance_to_ten` and `RegionArcSlot::set_active` still validate the clue graph. Only the second pass inside `ActiveArc::start` was removed.
- The new parity tests were not run against the previous code.
- Only `elnath_sim` and `elnath_worldgen` were built and tested. No `elnath_client` or `elnath_net` tests, GPU run or human playtest. Host RAM and CPU use were not monitored.
