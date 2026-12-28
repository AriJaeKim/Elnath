# Ford arrival forecast before departure

- Date: 2026-12-28 JST
- Tested commit: `8bf0aebd0679d273a971486fa9e6d1fa8957652a`
- Base: `origin/main` at `5dad7d1976338dc015f9216a77a65789d111143f`
- Host: Windows 11 Home, Rust 1.100.1, Intel Core i7-11370H, debug except the
  release profile below, CPU only

## Commands

| Command | Passed | Failed | Skipped |
|---|---:|---:|---:|
| `cargo fmt --all -- --check` | pass (0) | — | — |
| `cargo clippy --locked -p elnath_sim --all-targets -- -D warnings` | pass (0) | — | — |
| `cargo test --locked -p elnath_sim -- --test-threads=1` | 532 | 0 | 21 ignored, opt-in |
| `cargo test --release -p elnath_sim --lib ford_forecast_profile -- --ignored --nocapture` | 1 | 0 | — |
| `python -I -B tools/generate_architecture_map.py --check` | pass (0) | — | — |
| `python -I -B tools/audit_provenance.py` | pass (0) | — | — |
| `git diff --check 5dad7d1976338dc015f9216a77a65789d111143f..HEAD` | pass (0) | — | — |

The test command covered 35 targets. It ran as four concurrent groups of
targets (`--lib --bins` and `--test <name>`) plus `--doc`, and the counts are
the sum. Each group used `--locked` and one test thread. Cargo ran with one
build job, no incremental build and no debug information. Clippy ran just
before the commit on the same file contents. The profile binary was built with
`--locked` and then run directly, twice, after the other tests had finished.

An earlier focused run, before the commit, failed in the new testimony
fixture. Both speakers recorded the same event key, so no gossip was
exchanged. The fixture now gives each speaker a separate tick. Forecast code
did not change.

## Result

| Town phases | Count of 450 |
|---|---:|
| Wade finishes | 181 |
| Wade is swept back | 179 |
| Wade is refused | 90 |
| Arrival by the apprentice's phase 150 | 151 |

## Performance

`ford_forecast_profile` times each function with `std::time::Instant` and
`std::hint::black_box`. After one warm-up round it runs 21 rounds of
4,500,000 calls. `ford_forecast` cycles through all 450 phases.
`ford_preview` reads one game at a fixed phase. Times are release ns/call.

| Function | Run | Min | Median | Max | Heap allocations |
|---|---:|---:|---:|---:|---:|
| `ford_forecast` | 1 | 5.04 | 7.13 | 9.08 | 0 |
| `ford_forecast` | 2 | 5.12 | 7.09 | 9.54 | 0 |
| `ford_preview` | 1 | 42.26 | 52.21 | 89.77 | 0 |
| `ford_preview` | 2 | 41.07 | 50.61 | 57.09 | 0 |

There is no before value because the base has no forecast. It runs once per
terminal board, not in a tick or frame, so it adds no time to either. GPU
metrics are N/A because this slice draws nothing.

## Callers checked

- `Game::ford_preview`: `ford_forecast_matches_all_departures` compares every
  town phase with a real `Ford` and `Wade`, alternating seats. It checks bank
  phase, tide, outcome and route time, then checks from those outcomes that
  each wait is the shortest and each margin ends at the last safe departure.
- `ford_preview_appears_only_when_ford_would_be_accepted` covers both seats
  through no enrollment, missing seal, pending offer, seal given away, bank,
  depot, claimed crate, carrying in town and open repair. The missing-seal
  error is unchanged and the ridge still needs no seal.
- `ford_forecast`: `ford_forecast_rounds_each_leg_like_real_travel` compares
  six maps, including odd distances, with real travel at six bank phases
  each. `warmed_ford_forecast_allocates_nothing` measures zero heap requests
  over all 450 phases and one `ford_preview` read.
- Terminal board: `terminal_ford_preview_is_read_only` runs the same commands
  with and without extra board reads. Save bytes, turn digest, receipt, maker
  and tick match. Existing terminal digests are unchanged.
- `Game::tide` and the `Ford` and `Ridge` commands use the shared tide and
  departure checks. Existing expedition and atlas replay tests pass.

## Limitations

- The forecast assumes no turn is taken before departure. A turn by either
  player can move the tide, so the board computes it again each time.
- The 1,800 testimony checks use four praise and blame combinations in a
  separate `ResidentMemoryBank`, in both speaker orders. `ford_preview` takes
  no testimony, so they confirm isolation rather than an integration.
- `FordForecast` also carries `route_ticks`, used for the depot time on the
  board.
- The timings come from one laptop at about 15% background load. No test
  enforces a time limit.
- The desktop client does not show the forecast. No GPU run or human playtest
  was done.
- `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md` and `docs/BACKLOG.md` were
  outside this slice and still need the new entry at rollup.
