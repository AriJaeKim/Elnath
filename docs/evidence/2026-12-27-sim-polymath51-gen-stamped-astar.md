# Generation-stamped A* storage for resident routes

- Date: 2026-12-27 JST
- Tested commit: `728aec679c0b7c764b3668f57ab68893877f4590`
- Base: `origin/main` at `a3c699892059f8d1a618b045c48b0a0029797896`
- Host: Windows 11 Home, Intel Core i7-11370H, Rust 1.100.1, debug and release

## Commands

| Command | Passed | Failed | Skipped |
|---|---:|---:|---:|
| `cargo fmt --all -- --check` | pass (0) | — | — |
| `cargo clippy -p elnath_worldgen -p elnath_sim --all-targets -- -D warnings` | pass (0) | — | — |
| `cargo test -p elnath_worldgen -p elnath_sim --all-targets` | 604 | 0 | 25 |
| `cargo test -p elnath_worldgen --test nav profile_uncached_errands -- --ignored --nocapture` | 1 | 0 | 11 filtered |
| `cargo test -p elnath_worldgen --release --test nav profile_uncached_errands -- --ignored --nocapture` | 1 | 0 | 11 filtered |
| `python -I -B tools/audit_save_compat.py` | pass (0) | — | — |
| `python -I -B tools/audit_privacy.py` | pass (0) | — | — |
| `python -I -B tools/audit_provenance.py` | pass (0) | — | — |
| `git diff --check` and `git diff --check origin/main HEAD` | pass (0) | — | — |
| `python -I -B tools/generate_architecture_map.py --check` | — | fail (1), stale map | Refresh deferred to rollup |

The 35 simulation targets passed 519 tests with 20 ignored. The 10
world-generation targets passed 85 with five ignored. No tests were
filtered out of the all-targets run. The ignored cases cover opt-in
profiles, long sweeps, the full recording limit and extended race,
physics and replay checks. The new timing profile ran separately in
both builds. All four unchanged `zero_drift` tests passed.

Builds and tests ran sequentially with `CARGO_BUILD_JOBS=2`,
`CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and
`RUST_TEST_THREADS=1`. The provenance audit invoked read-only
`cargo metadata` while Clippy was active.

## Callers checked

- `Navigator::next` keeps one lazy `SearchScratch` per resident in
  `RouteMemo`. Both the memo and its owning `Simulation` are outside the
  serialized `State`. No Serde annotation or schema change is needed.
  The compatibility audit reports session and atlas schema 1 and region
  checkpoint schema 5.
- `resident_replay_matches_fresh_routes_across_64_seeds` compares two
  simulations for seeds 0 through 63, one clearing all route memos before
  every tick. After 120 ticks per seed, checkpoint bytes and digests agree,
  and restoring each checkpoint reproduces the digest. The aggregate
  BLAKE3 digest of the 64 ordered digests matches the value measured with
  the original allocating search before editing production code,
  `5c52f1a5da9d2e44f3be8d7c59d26aa5106dcbb3dc83d96100b646cd161a28c9`.
- `reused_search_matches_fresh_paths_and_exact_budgets_across_64_seeds`
  reuses one scratch across 64 bakes. For each of 128 directed routes it
  finds the first successful fresh budget by binary search, then compares
  grid and millimetre results at that budget, one below, zero, 1,024 and
  the first successful budget again. This gives 1,280 comparisons including
  failures and retries. The unchanged `zero_drift` suite independently
  checks the published hashes.
- The wrap test leaves a live frontier and a generation-1 start score of
  zero, forces `u32::MAX`, then reverses the route. It checks the new
  frontier, reset stamps and untouched scores and parents on a later search.
  The resize test changes sides 5 → 3 → 7 and checks generation 1, zeroed
  prefix stamps and a corner-to-corner route on each grid.

## Performance

`warm_errands_allocate_only_the_returned_path` uses the existing per-thread
heap counter. After one warm-up search, 256 successes each requested exactly
one allocation of the returned millimetre path's byte length. All 256
insufficient-budget attempts made zero requests. For the usual 65 × 65 grid
and 1,024-expansion budget, three u32 arrays use 50,700 bytes and the
2,050 reserved frontier entries use 24,600 bytes per warmed memo, excluding
vector headers, allocator overhead and the returned path. Other budgets or
larger grids can require growth. This clean-room Rust change takes the
generation idea from libGDX's Apache-2.0 `IndexedAStarPathFinder` and adds
no dependencies.

`profile_uncached_errands` cycles 256 reachable door-to-bench pairs on
seed 42 for 10,000 queries after warming every pair once. It bypasses the
route memo and times individual millimetre searches including path disposal,
using a 1,024-expansion budget and nearest-rank percentiles. The baseline
used the same test harness and allocator with the original `find_path_mm`.
The new run uses `find_path_mm_with` and one scratch. Each pair below ran
the saved base and tested executables with
`--ignored --nocapture --exact profile_uncached_errands`, alternating
which ran first. Each column reports the median of five runs in nanoseconds.

| Profile | Base p50 | New p50 | Base p95 | New p95 | p95 reduction |
|---|---:|---:|---:|---:|---:|
| Release | 4,000 | 1,500 | 20,000 | 3,500 | 82.5% |
| Debug | 36,900 | 15,500 | 77,200 | 44,000 | 43.0% |

| Profile | Five base p95 values (ns) | Five new p95 values (ns) |
|---|---|---|
| Release | 20,900 / 20,500 / 19,200 / 20,000 / 18,700 | 4,000 / 3,100 / 3,500 / 3,000 / 3,800 |
| Debug | 93,100 / 93,300 / 77,200 / 62,700 / 73,900 | 29,200 / 53,200 / 51,500 / 44,000 / 36,000 |

Separate single Cargo invocations measured release p95 of 26,500 → 2,800 ns
and debug p95 of 89,000 → 49,000 ns. The paired medians exceed the 25%
target in both profiles. Host load varied. These are search timings for one
town. They do not measure whole ticks or frames.

## Limitations

The four project indexes are reserved for rollup. Independent review is
pending. No GPU run or human playtest was performed for this CPU-only change.
