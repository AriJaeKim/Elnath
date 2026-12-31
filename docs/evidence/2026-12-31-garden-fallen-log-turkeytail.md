# Turkeytail bracket fungi on fallen meadow logs

- Date: 2026-12-31 JST
- Tested commit: 8efd59183568600a9e769d7a384a6b4d4c4a14a2 (rebased from d0bb2291c29315837d13b16fb54458a5400a38fa onto main; `crates/elnath_client/src/garden.rs` bit-identical, only `docs/ARCHITECTURE_MAP.md` regenerated)
- Base: main at dc50b9410080104fa1ea925191c2ae285d51effa
- Host: Windows 11, CPU only, debug, rustc 1.100.1, `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`

## Commands

Run on the tree committed as the tested commit, before the commit was made. Nothing changed in between.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test -p elnath_client --bin elnath_client garden:: -- --test-threads=2 --nocapture` | 20 | 0 | 0 (1487 filtered out) |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, 0 findings) | 0 | 0 |

An earlier run of the same test command had 19 passed and 1 failed: an inner band vertex at a fan's side edge sat on the most tilted facet. The fan half-angle went from 75 to 70 degrees and the table above is the rerun.

Printed by the tests: 339 of 1377 fallen logs chosen (0.246) over 64 seeds; 115 chosen logs over 24 seeds, lowest fan vertex 0.077 m above terrain.

## Callers checked

- `garden::plant` (called by `scenery::spawn`): `turkeytail_planting_adds_no_entity_or_material` and the existing sward test plant generated regions.
- `Sward::new` now takes its world millimetres from `world_mm`: the two pasture sward tests pass.

## Limitations

- No GPU run, capture or human playtest. Size, band contrast and visibility behind tall grass are unreviewed.
- Terrain clearance is checked on 24 seeds, not proven for every slope.
- Fans are drawn only; they have no collision.
- The full `elnath_client` test suite and the workspace tests were not run locally.
