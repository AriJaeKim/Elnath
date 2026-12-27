# Regional board publication and dormant terrain eviction

- Date: 2026-12-28 JST
- Tested commit: `243a9b6cdcca33bf37f9836f35eeb4134e184ef0`
- Base: `origin/main` at `afea0127688a46535333d012590c750f0983562b`
- Host: Windows 11 Home, Intel Core i7-11370H, Rust 1.100.1, unoptimized test profile

## Commands

The build used `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, an empty `RUSTC_WRAPPER`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`. The test run set `RUST_TEST_NOCAPTURE=1` to retain timings. Host checks preceded Cargo invocations.

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_sim -p elnath_net --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_sim -p elnath_net --all-targets` | 800 (exit 0) | 0 | 32 ignored |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), zero findings | 0 | 0 |
| `git diff --check` and `git diff --check HEAD^ HEAD` | pass (exit 0 each) | 0 | 0 |

Cargo reported 832 tests across 67 binaries. `elnath_net` had 269 passed, 0 failed and 12 ignored. `elnath_sim` had 531 passed, 0 failed and 20 ignored.

## Performance

The tests measure elapsed time with `Instant` for isolated CPU work over 60 iterations, equivalent to one second at 60 Hz. They assert operation counts and correctness. Timings depend on host load.

| Work over 60 iterations | Before | After | Before time | After time |
|---|---:|---:|---:|---:|
| 100 alternating seats, 2 regions | 6,000 builds | 120 builds | 2.4841 ms | 292.5 µs |
| Same seats grouped by region | 120 builds | 120 builds | 186.4 µs | 134.5 µs |
| Trim eligibility, 10,000 visited slots | 600,000 slot checks | 0 slot checks | 17.2788 ms | 600 ns |

`board_build_counts_and_cpu_time` compares the former preceding-region cache with warmed per-region storage using the same simulation references. Alternating seats avoid 5,880 builds per second (98%). The grouped case measures lookup overhead when there were already only two builds per publication. Each listing retains its commission and board vectors across refreshes. Tests check stable backing pointers for commissions and all six nested board vectors. New capacity can be needed when the active set or board grows. No allocator instrumentation was used. Owner message construction and transport are outside the timed loop.

`unchanged_history_skips_trim_scans` steps an atlas with one active region and 9,999 synthetic stored slots for 60 ticks and observes zero trim scans. The timed comparison isolates the old count predicate and the new constant-time budget check. The separate loop that finds occupied regions still visits the history. Eviction still sorts by simulation tick and then coordinate when over budget.

## Callers checked

- `Simulation::region_board` and `RegionalListing::refresh` both call `Simulation::region_board_into`. The simulation fills wildlife, plots, civics and duels in place. The server retains the board between publications and no longer projects living state itself.
- `region_board_into_reuses_buffers_across_populated_and_empty_regions` checks populated values against the fixture, compares reused boards with owned snapshots and checks that the wildlife, plot, owner, duel offer, active duel and notice buffers retain their addresses when cleared and refilled.
- `ZoneServer::publish` keeps the original seat loop and builds each listing only after all three owner senders are available. `publish_waits_for_all_senders_and_rebuilds_even_at_the_same_tick` checks missing senders, same-tick refresh and an active region without an eligible link.
- `alternating_and_grouped_publications_preserve_protocol_13_bytes` compares each of 100 slots across 60 publications in both traversal orders against the former algorithm. It compares postcard payload bytes, update kind, acknowledgment reliability and silence for the same owner. The trace includes movement, enabling living systems and a notice in one region. The existing duel and frozen-midnight tests compare populated and expired views against `Simulation::region_board`.
- `Atlas::step_with_refund_policy` counts a successful load before arrival validation. `refused_load_at_budget_evicts_the_oldest_then_lowest_coordinate` checks a width mismatch, a repeat refusal, tied eviction and repeated explicit unload. `crossings_restore_and_forced_unloads_replay_identically` crosses ten borders with two actors, checks oldest-first eviction against known positions and compares canonical save bytes and BLAKE3 digests with forced unloading and checkpoint replay through a split and reunion. The full suite also passed seeded journal replay from the beginning and checkpoints, and the recorded-byte atlas checks for seeds 0, 8, 42 and 99.

## Limitations

The ignored tests cover opt-in profiles, long simulations, terrain sweeps, a network soak and live database tests. The PostgreSQL launcher passed without running SQL because `ELNATH_DATABASE_URL` was unset. No GPU run, human playtest or end-to-end server throughput measurement was performed. No protocol, save schema or dependency changed. Index refresh, architecture map verification and independent blind review are deferred to rollup.
