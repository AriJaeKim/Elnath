# Silver Palace facade hardware craft

- Date: 2026-12-31 JST
- Tested commit: 7a7f67c1df8d0624de9898f52d6f6244f68034e2
- Base: main at aba77ce447f1ddee70c2744e51bd82ee171728d1
- Host: Windows 11 desktop, CPU only, debug build

## Commands

Cargo ran with `CARGO_BUILD_JOBS=2` and `CARGO_INCREMENTAL=0`. The Cargo commands ran on the working tree whose Rust source became the tested commit. The architecture check and privacy audit ran before the commit and again on it.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client facade:: -- --test-threads=2` | 35 | 0 | 0 ignored |
| `cargo test -p elnath_client --bin elnath_client -- street:: room:: scenery:: --test-threads=2` | 43 | 0 | 0 ignored |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, 0 findings) | 0 | 0 |

## Callers checked

`scenery::spawn` → `facade::blocks` → `Facade::build` → `pieces`, which calls `tiebacks`, `shopfronts` and `door`. Unit tests exercised it over the houses of seeds 0 to 63.

- Tiebacks: 2,252 fitted and 0 skipped. Each tongue was swept from latched to 90 degrees in 5 degree steps. The skip path has two blocked fixtures, one with an obstacle 10 to 18 mm below the pivot, because no generated house takes it.
- Forge mark: one on each forge, none on a cottage.
- Boot scraper: both sides occur, and mirrored fixtures match.
- Far mesh: none of the five new part names is in `DISTANT`, and the existing far vertex and batch totals are unchanged.
- Near mesh: Forges have 11,016 to 11,264 triangles in 7 batches and cottages 7,464 to 11,152 in 6, within the 12,000 limit and the existing batch counts.

## Performance pass

The parts are built once with the facade. They join existing finish batches and add no entity, per-frame work or simulation state. Frame time was not measured.

## Good coding practices pass

Clippy and rustfmt are clean. The change uses the existing `Kit`, `extrude` and `strip` helpers and adds no dependency or asset. The tieback clearance test compares triangle bounds, since merged courses such as the quoins span the whole house.

## Limitations

No GPU or Vulkan run, no capture and no human play. Readability of the hardware at street distance is not proven. The clearance checks compare triangle bounds, so a swing volume wholly inside a closed solid would not be found by them. The hardware has no collision or interaction, and the tongues never move in play. Round 1 blind review found three issues, fixed in the tested commit. No re-review of the fixes has run yet.
