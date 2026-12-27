# Solo wilds gather forecast

- Date: 2026-12-28 JST
- Tested commit: 193257e48d3ca27f5e53eebe2740e31dc96c9849
- Base: origin/main at 8c869b26546f09d03282b6ebc42b942045cfff8e
- Host: Windows 11 Pro, AMD Ryzen 7 7800X3D, unoptimized dev and test profiles

## Commands

Cargo used `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, an empty `RUSTC_WRAPPER`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`.

| Command | Passed | Failed | Ignored / skipped |
|---|---:|---:|---:|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_sim -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_sim --test wilds -- --test-threads=1` | 12 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- wilds --test-threads=1` | 12 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0, 60 assets, 898 crates) | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0, 0 errors, wilds 16 keys per locale) | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_audit_locales.py"` | 23 | 0 | 0 |
| `git diff --check 8c869b26546f09d03282b6ebc42b942045cfff8e..HEAD` | pass (exit 0) | 0 | 0 |

The client name filter left out 1,114 other tests in the binary.

## Forecast against real midnights

- `preview_matches_real_midnight_grid` covers 4 biomes, 0 to 40 gathers and 2 starting stocks: 328 previews checked against 656 real midnights, each run by both `step` and `fast_forward_dormant`. All agree. An undisturbed region still stores no ecology.
- From settled stocks, flora falls from healthy to sparse on gather 13 in Meadow, 11 in Highland, 12 in Riverside and 13 in Coastal. The cue therefore shows after 12, 10, 11 and 12 gathers.
- `preview_obeys_rollover_and_dormancy` covers the pressure cap at 39, 40 and 41 gathers, recovery from zero flora, partial and interrupted work, work finished on the midnight tick and one tick late, a full bag, living revision 0, saved pressures that are not multiples of 250 and a 30-day wake. Calling the preview around every tick left digests, saves, items, skills and disciplines identical.

## Callers checked

- `midnight_days` and `Simulation::wilds_tonight` share `after_one_day`. The preview copies only the `Copy` stocks and pressure.
- The solo wilds panel is the only caller of `wilds_tonight`. It shows the cue only when another gather can finish, stopping leaves flora healthy or better, and one more does not. Tests cover the gather before, at and after that point in both locales, the too-late and blocked rows, and in-progress work near midnight.
- Online play has no `RegionJournal`, so the panel stays hidden. Removing and restoring the journal left no stale cue. No protocol or network file changed.

## Performance and coding practices

- `refresh` made zero heap calls and zero `Text` writes over 60 unchanged frames, and zero heap calls with one `Text` write per changed forecast, in both locales. A newly loaded simulation still computes its spawn table once on first use, as before; the test does that before measuring.
- The forecast is cached by region, biome, revision, day, full stock and all three pressures. A test changes each field and confirms a new result. Whether another gather is possible is keyed separately.
- The panel stays 368 x 58 px. The widest forecast rows in both locales are not shortened and do not touch other rows, the bar or the panel edge. The crowded HUD test passes in both locales. The cue colour passes 4.5:1 on the panel.
- No new dependency, save field or replay command.

## Limitations

- The row shows tiers, not stock values, so a loss within one tier is not visible.
- No GPU run, visual inspection, human playtest or independent blind review was performed. The full workspace test suite was not run.
- `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md` and `docs/BACKLOG.md` were outside this slice and still need their entries in the rollup.
