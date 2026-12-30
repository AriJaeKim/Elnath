# Engine Stream 23: traffic peaks, prefetch ranking and navigation border runs

2026-12-30. Windows 11, CPU only, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`.

- Base: `d534d5e8272c393d429a748971fee7744bdb4946`
- Tested commit: `4763745b2769ab52330069e3010ae7832f448da8`

Rebased onto `6410141b`. All seven Rust files are byte-identical to tested commit `4763745b`.
Cargo tests were not rerun locally after rebase. GitHub CI covers `elnath_net`, `elnath_sim` and `elnath_worldgen` on the exact head.

## Changes

- `ZoneServer::take_traffic_peaks` returns the largest single-frame byte counts and highest completed-interval rates since the previous take. The server log line prints them.
- `Atlas::prefetch_plan_for` selects its nearest `PREFETCH_CACHE_MAX` missing regions and sorts only those. Candidate lists and cache eviction still rank every region.
- `NavBake::border_runs` and `ReachabilityReport::borders` list contiguous reachable runs per edge.

## Checks on the tested commit

| Command | Result |
| --- | --- |
| `cargo fmt --check` | pass |
| `cargo clippy --locked -p elnath_net -p elnath_sim -p elnath_worldgen --all-targets -- -D warnings` | pass |
| `cargo test --locked -p elnath_net -- --test-threads=2` | 281 passed, 0 failed, 12 ignored |
| `cargo test --locked -p elnath_sim -- --test-threads=2` | 603 passed, 0 failed, 21 ignored |
| `cargo test --locked -p elnath_worldgen -- --test-threads=2` | 110 passed, 0 failed, 6 ignored |
| `python -I -B tools/generate_architecture_map.py --check` | current |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `python -I -B tools/audit_provenance.py` | pass |
| `git diff --check origin/main` | pass |

## Passes

- Performance: the meter adds a fixed number of comparisons per frame. The prefetch plan no longer sorts regions it discards. `reachability_report` now scans all four edges in full and allocates the runs, where it used to stop at the first reachable sample. Nothing was timed, so no speedup is claimed.
- Good coding practices: no new dependency. Saves, replay, protocol and CLI navigation output are not changed.

## Disclosures

- The task named an `elnath_server` crate, which does not exist. The traffic meter and server binary are in `elnath_net`, so that crate was changed and tested instead.
- `elnath_worldgen/src/lib.rs` also changed, to export `BorderRuns`.
- Peak tests drive a `Meter` directly. No test reads the printed log line, and no live server was run.
- The border runs have no cross-region stitching consumer yet.
- Ignored tests were not run. No GPU run or human playtest.
- Independent blind review has not been done.
