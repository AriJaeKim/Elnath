# Regional board publication and dormant terrain eviction

- Date: 2026-12-28 JST
- Tested commit: `ff9a094e08352767f87f14e03cfc247b3e4ffc5c`
- Base: `origin/main` at `afea0127688a46535333d012590c750f0983562b`
- Host: Windows 11 Home, Intel Core i7-11370H, Rust 1.100.1, unoptimized test profile

## Commands

The build used `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, an empty `RUSTC_WRAPPER`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`. The test run set `RUST_TEST_NOCAPTURE=1` to retain timings. Host checks preceded Cargo invocations.

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_sim -p elnath_net --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_sim -p elnath_net --all-targets` | 799 (exit 0) | 0 | 32 ignored |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), zero findings | 0 | 0 |
| `git diff --check` and `git diff --check HEAD^ HEAD` | pass (exit 0 each) | 0 | 0 |

Cargo reported 831 tests across 67 binaries. `elnath_net` had 269 passed, 0 failed and 12 ignored. `elnath_sim` had 530 passed, 0 failed and 20 ignored.

## Performance

The tests measure elapsed time with `Instant` for isolated CPU work over 60 iterations, equivalent to one second at 60 Hz. They assert operation counts and correctness. Timings depend on host load.

| Work over 60 iterations | Before | After | Before time | After time |
|---|---:|---:|---:|---:|
| 100 alternating seats, 2 regions | 6,000 builds | 120 builds | 4.1092 ms | 624.2 µs |
| Same seats grouped by region | 120 builds | 120 builds | 252.9 µs | 229.5 µs |
| Trim eligibility, 10,000 visited slots | 600,000 slot checks | 0 slot checks | 34.9368 ms | 1 µs |

`board_build_counts_and_cpu_time` compares the former preceding-region cache with warmed per-region storage using the same simulation references. Alternating seats avoid 5,880 builds per second (98%). The grouped case measures lookup overhead when there were already only two builds per publication. Each listing retains its commission and board vectors across refreshes. Tests check stable backing pointers for commissions and populated active duels. New capacity can be needed when the active set or board grows. No allocator instrumentation was used. Owner message construction and transport are outside the timed loop.

`unchanged_history_skips_trim_scans` steps an atlas with one active region and 9,999 synthetic stored slots for 60 ticks and observes zero trim scans. The timed comparison isolates the old count predicate and the new constant-time budget check. The separate loop that finds occupied regions still visits the history. Eviction still sorts by simulation tick and then coordinate when over budget.

## Callers checked

- `ZoneServer::publish` keeps the original seat loop and builds each listing only after all three owner senders are available. `publish_waits_for_all_senders_and_rebuilds_even_at_the_same_tick` checks missing senders, same-tick refresh and an active region without an eligible link.
- `alternating_and_grouped_publications_preserve_protocol_13_bytes` compares each of 100 slots across 60 publications in both traversal orders against the former algorithm. It compares postcard payload bytes, update kind, acknowledgment reliability and silence for the same owner. The trace includes movement, enabling living systems and a notice in one region. The existing duel and frozen-midnight tests compare populated and expired views against `Simulation::region_board`.
- `Atlas::step_with_refund_policy` counts a successful load before arrival validation. `refused_load_at_budget_evicts_the_oldest_then_lowest_coordinate` checks a width mismatch, a repeat refusal, tied eviction and repeated explicit unload. `crossings_restore_and_forced_unloads_replay_identically` crosses ten borders with two actors, checks oldest-first eviction against known positions and compares canonical save bytes and BLAKE3 digests with forced unloading and checkpoint replay through a split and reunion. The full suite also passed seeded journal replay from the beginning and checkpoints, and the recorded-byte atlas checks for seeds 0, 8, 42 and 99.

## Limitations

The ignored tests cover opt-in profiles, long simulations, terrain sweeps, a network soak and live database tests. The PostgreSQL launcher passed without running SQL because `ELNATH_DATABASE_URL` was unset. No GPU run, human playtest or end-to-end server throughput measurement was performed. The server fills the public view in place to reuse nested buffers. Future changes to `Simulation::region_board` must keep this projection in sync. No protocol, save schema or dependency changed. Index refresh, architecture map verification and independent blind review are deferred to rollup.
