# Faster `elnath_sim` tick with identical digests

- Date: 2026-12-24 JST. The last release sweeps ended shortly after midnight.
- Tested commit: `493654aaeedfb5e3d6beff35f3b8372b69939e56`, which fixes the review findings. Its runs are under [Review fixes](#review-fixes).
- First tested commit: `4361c45b0d42dcb234ba6980d55a497254708b71`, for the commands, digests and timings below. The timings ran on `48ce8692bceccea96336de93e52fdb6b071324f3`, whose code is the same. Only the project indexes changed after it.
- Base: `origin/main` at `982e3945f0bd10f9d04d447f1665fd37cdfb0853`
- Host: `secondary Windows 11 laptop`, Windows 11, CPU only, Rust 1.100.1. Debug build for the test suites, release build for profiles and sweeps.

## Result

A simulated day with residents takes about a quarter of the time and 83 to 153 times fewer heap requests. Every compared digest is the same. This is not the tenfold gain that was hoped for. Raw route queries, digests, saves and restores are not faster.

## Review fixes

A blind review found one case in which the port differed from Rapier. With no wall near, the port asks the terrain directly and accepted a hit at exactly the cast's length. Rapier's scene query (`Bvh::find_best`) keeps only hits nearer than that. The direct cast now has the same limit. `NOTICE` now names the upstream functions that were ported.

`a_hit_at_the_very_end_of_a_cast_is_no_hit` casts at a slope with the measured time of impact as the length and compares the port with Rapier. With the limit removed it fails: the port returns the hit and a nudge off the slope, while Rapier takes the whole step.

All of these ran on `493654aaeedfb5e3d6beff35f3b8372b69939e56` with `CARGO_BUILD_JOBS=2`. The debug suites ran as four parallel `cargo test --locked -p elnath_sim` commands that together cover every target.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -p elnath_sim`, split as above | 267 | 0 | 12: six profiles and six long release tests. The six long tests ran below. |
| `cargo test --locked --release -p elnath_sim --lib -- --ignored --nocapture --test-threads=2 a_million hits_beyond` | 2 | 0 | 0 |
| `cargo test --locked --release -p elnath_sim --test sim_perf sixty_four -- --ignored --test-threads=2` | 1 | 0 | 0 |
| `cargo test --locked --release -p elnath_sim --test sim_perf a_day_keeps -- --ignored --test-threads=2` | 1 | 0 | 0 |
| `cargo test --locked --release -p elnath_sim --test seed_sweep -- --ignored --test-threads=2` | 1 | 0 | 0 |
| `cargo test --locked --release -p elnath_sim --test economy_stress a_year -- --ignored --nocapture --test-threads=2` | 1 | 0 | 0 |
| `cargo clippy --locked -p elnath_sim --all-targets -- -D warnings` | pass, exit 0 | | |
| `cargo fmt --check` | pass, exit 0 | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B tools/audit_provenance.py` | pass, exit 0: 884 crates, 41 assets, 0 errors | | |
| `git diff --check` from the base to the tested commit | pass, exit 0 | | |

The timings and the `elnath_core`, `elnath_worldgen` and `elnath_net` suites were not repeated.

### The `APART_M` margin

A cast skips a terrain triangle only if the swept capsule provably stays more than the 10 mm skin plus `APART_M` (20 mm) away from it. That is safe while no cast reports a hit from further beyond the skin than `APART_M`. Rapier's casts stop at a relative tolerance, so they do overshoot the skin a little.

| Measurement | Casts | Hits | Furthest beyond the skin | Margin |
|---|---:|---:|---:|---:|
| Noted in `glide.rs` with the original port. Its harness was not kept. | 22 million | not recorded | 2.04 mm | 9.8× |
| `hits_beyond_reach_stay_within_the_margin`, on the tested commit | 22,000,006 | 683,500 | 1.38 mm | 14.5× |

The test casts the walking capsule at the triangles around random places on 50 generated regions, in random directions and over up to 0.35 m. A falling body moves at most 0.3 m in a tick. It fails if a hit lies beyond the margin by either of the two checks that skip triangles. The samples differ, so it does not reproduce the 2.04 mm. This is a measured bound, not a proof. `a_million_sweeps_match_rapier_bit_for_bit` and the debug builds also compare whole moves with Rapier.

## Commands

Built with `--locked` and `CARGO_BUILD_JOBS=2`. Suites ran one after another with `--test-threads=2`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -p elnath_core --no-fail-fast -- --test-threads=2` | 31 | 0 | 0 |
| The same for `elnath_worldgen` (includes `zero_drift`) | 42 | 0 | 2 timing profiles |
| The same for `elnath_sim` (includes `economy_stress`, `nav_routes`, `atlas_codec`, `seed_sweep`) | 266 | 0 | 11: six profiles, five long release tests. The five and four of the profiles ran below. |
| The same for `elnath_net` (includes `race_model_check`) | 150 | 0 | 10: eight need PostgreSQL, one timing profile, one sustained loss soak |
| `cargo test --locked --release -p elnath_sim --test sim_perf sixty_four -- --ignored --test-threads=2` | 1 | 0 | 0 |
| `cargo test --locked --release -p elnath_sim --test sim_perf a_day_keeps -- --ignored --test-threads=2` | 1 | 0 | 0 |
| `cargo test --locked --release -p elnath_sim --test seed_sweep -- --ignored --test-threads=2` | 1 | 0 | 0 |
| `cargo test --locked --release -p elnath_sim --lib a_million -- --ignored --test-threads=2` | 1 | 0 | 0 |
| `cargo test --locked --release -p elnath_sim --test economy_stress a_year -- --ignored --nocapture --test-threads=2`, on the base and on the tested commit | 1 each | 0 | 0 |
| `cargo clippy --locked -p elnath_core -p elnath_worldgen -p elnath_sim -p elnath_net --all-targets -- -D warnings` | pass, exit 0 | | |
| `cargo fmt --all -- --check` | pass, exit 0 | | |
| `python -I -B tools/audit_provenance.py` | pass, exit 0: 884 crates, 41 assets, 0 errors | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B tools/test_architecture_map.py` | 7 | 0 | 0 |
| `git diff --check` from the base to the tested commit | pass, exit 0 | | |

## Digests

- `sim_perf.rs` was committed first, with digests recorded from the unchanged code: half a minute and a day on six regions, two days on each of 64 seeds, 30 days on two regions, and an atlas run with 16 border trips and 320 saves and restores. All match after the change.
- The 365-day economy sweep printed the same rows on both versions, with a digest prefix for seeds 7, 42 and 99 at days 30, 90 and 365.
- `a_million_sweeps_match_rapier_bit_for_bit` compares the new capsule move with Rapier's own, bit by bit, over 50 seeds.
- `remembered_steps_and_routes_change_nothing` runs three days with and without the caches, then plants false memories to show that the comparison would notice.

## Timings

`cargo test --release -p elnath_sim --test sim_perf -- --ignored --nocapture --test-threads=1`

The profile of each version was built once and run three times in the order before, after, after, before, before, after. Times are the median of the three runs and the ratio is between medians. Heap numbers did not vary between runs. The first "before" run hit a burst of other load, which the median leaves out.

One simulated day, 14,400 ticks. "Crowd" is a made-up region with 64 residents.

| Region | Total ms | Speedup | p50 µs | p95 µs | p95 speedup | Heap requests | Heap bytes |
|---|---:|---:|---:|---:|---:|---:|---:|
| Seed 0 | 1771.6 → 402.9 | 4.40× | 111.8 → 22.7 | 265.1 → 67.4 | 3.93× | 1,118,423 → 8,645 (129×) | 334,449,232 → 27,352,588 |
| Seed 8 | 1065.4 → 265.4 | 4.01× | 40.0 → 6.4 | 265.6 → 68.8 | 3.86× | 668,170 → 7,242 (92×) | 201,071,432 → 19,446,468 |
| Seed 42 | 3372.3 → 843.7 | 4.00× | 202.2 → 49.3 | 502.1 → 129.1 | 3.89× | 2,055,947 → 17,301 (119×) | 613,034,064 → 51,317,652 |
| Seed 99 | 570.3 → 152.1 | 3.75× | 0.2 → 0.1 | 193.2 → 50.9 | 3.80× | 355,963 → 2,331 (153×) | 110,159,100 → 14,035,136 |
| Seed 1337 | 949.6 → 239.7 | 3.96× | 0.2 → 0.1 | 279.6 → 70.6 | 3.96× | 602,026 → 7,218 (83×) | 184,045,848 → 19,137,076 |
| Crowd | 10549.4 → 2877.2 | 3.67× | 552.9 → 147.2 | 1806.3 → 550.2 | 3.28× | 6,848,459 → 72,584 (94×) | 2,041,897,996 → 222,191,428 |

The 240 ticks of that day on which residents decide, including routines and the market, are 3.55× to 4.28× faster in total.

Thirty simulated days, one run of each version:

| Region | Total ms | Speedup | p50 µs | p95 µs | p95 speedup | Heap requests | Heap bytes |
|---|---:|---:|---:|---:|---:|---:|---:|
| Seed 8 | 37713.1 → 5193.3 | 7.26× | 63.3 → 6.3 | 247.3 → 44.6 | 5.54× | 22,559,003 → 100,298 (225×) | 6,758,426,356 → 473,309,024 |
| Crowd | 266019.4 → 73745.1 | 3.61× | 401.7 → 105.7 | 1870.2 → 556.0 | 3.36× | 178,608,271 → 1,220,150 (146×) | 53,321,064,612 → 5,548,306,488 |

Atlas with the crowd region and two actors:

| Operation | Total ms | Speedup | p95 µs | Heap requests | Heap bytes |
|---|---:|---:|---:|---:|---:|
| Tick, 1,167 calls | 699.9 → 239.0 | 2.93× | 2027.9 → 717.6 | 516,550 → 53,186 (9.7×) | 184,871,756 → 189,607,552 |
| Leave a region, 8 | 6.2 → 3.8 | 1.63× | 2424.4 → 1140.9 | 3,308 → 1,072 | 4,265,048 → 14,661,096 |
| Return after a day, 8 | 30.7 → 24.6 | 1.25× | 5502.9 → 3327.2 | 10,912 → 10,648 | 6,448,696 → 6,466,872 |
| Digest | 48.3 → 48.7 | 0.99× | 321.0 → 331.4 | 2,708 → 2,708 | 15,012,166 → 15,012,166 |
| Save | 56.1 → 55.9 | 1.00× | 364.9 → 350.8 | 2,060 → 2,060 | 113,345,200 → 113,345,200 |
| Restore | 527.5 → 524.0 | 1.01× | 2413.9 → 2395.3 | 442,100 → 442,100 | 456,276,486 → 457,899,526 |

Raw route queries read 1.15× to 1.49× faster, but their code and heap use did not change. Treat that as the noise of this host for calls of a few microseconds.

## Callers checked

- `Simulation::step` → `Terrain::walk` for residents and actors: the pinned digests, `region_sim`, `hitbox`, `worldgen_sim` and `nav_routes`.
- `Atlas::step`, crossings, `save` and `restore`: `atlas`, `atlas_codec`, the pinned atlas run and the `elnath_net` server tests.
- `Cargo.lock`, the manifests, `PROTOCOL_ID`, the save formats and `elnath_client` are unchanged. The caches are never saved.
- No `unsafe` in `src`. The counting allocator that `atlas_codec.rs` already had moved to `tests/support/heap.rs`, so `sim_perf.rs` can share it.

## Limitations

- Each loaded region now holds up to 3.5 MiB of remembered steps once a resident has walked there. That is why the atlas tick and departure rows ask for more bytes.
- A tick still makes 0.2 to 5 heap requests on average, so the hot path is not free of allocations.
- `origin/main` moved to `436fc0ecb4ec44ce3a887d5b32eca71f45c82a02` during the work. These runs do not cover the combination. A trial merge conflicts only in the generated `docs/ARCHITECTURE_MAP.md`.
- Pins were recorded and checked on this host only. No other platform ran them.
- Debug builds repeat every move with Rapier to compare, so they gain nothing from this change.
- The `elnath_client` tests, the PostgreSQL tests and the loss soak did not run. No GPU run and no human playtest.
- `glide.rs` follows Rapier 0.36.1. An upgrade must port the controller again and rerun the million-move test.
