# Net recovery and client reconciliation

Verified on 2026-12-26 JST at `cde663c31b8c67cb1baf8c260e4cc453f84f818a`, based on `be88d90c11d812576fbecb6cf4a1f5418fc76b0a`.

## Recovery

For an existing atlas, `load_zone` requires the newest or previous checkpoint to match the atlas bytes. A missing seat file or unmatched generation stops recovery before any write. A new world still starts at zero. Tests cover both sides of an interrupted rename, older and newer mismatches, and a server process refusing a different generation with the same seed and seat count.

For a deliberate solo or legacy import, stop writers and discard outstanding retries. Call `ZoneSave::import_solo(path)` before `load_zone`. It writes fresh zero counters for a missing or unmatched history, keeps a matching history and refuses damaged or foreign files. It leaves atlas bytes intact. This is a library helper only. Restore both files together for normal recovery.

## Client

Retries require the same server, world seed, authenticated peer and slot. Local links use the save path or the live world instance. The local test copies identical atlas bytes to another save. The UDP test restarts on the same endpoint, verifies a repeated gift runs once, then switches seeds and checks that no retry arrives. Protocol 12 has no persistent world UUID. Replacing a world at the same UDP address or save path with the same seed, peer and slot requires a fresh client.

Ordered ledger fields still apply when their movement acknowledgement is stale. Both channels check wrapping ticks, wrapping submission numbers and decreasing hold counts. An ordered region crossing establishes the new body without adding travel between coordinate systems. Tests cover both delivery orders and equal-tick crossings.

## Checks

The compiler wrapper was disabled, Cargo used two jobs, and test and dev debug info were off. Counts below are unique tests. The expanded process test was rerun separately and passed.

| Command or target | Passed | Failed | Ignored |
| --- | ---: | ---: | ---: |
| `cargo test -j 2 -p elnath_net --lib` | 109 | 0 | 1 |
| `checkpoint_failure`, `convergence` | 2 | 0 | 0 |
| `mastery_wire` | 4 | 0 | 0 |
| `net_perf` | 4 | 0 | 1 |
| `persistence` | 2 | 0 | 0 |
| `reconnect_gift`, `restart_gift`, `restart_gift_process` | 3 | 0 | 0 |
| `seat_cleanup`, `seat_recovery` | 2 | 0 | 0 |
| **Total** | **126** | **0** | **2** |

The two ignored tests are release timing profiles. Integration coverage was limited to the ten named targets.

```text
cargo test -j 2 -p elnath_net --no-fail-fast --test persistence --test restart_gift --test restart_gift_process --test reconnect_gift --test seat_recovery --test seat_cleanup --test checkpoint_failure --test convergence --test mastery_wire --test net_perf
```

| Check | Result |
| --- | --- |
| `cargo clippy -j 2 -p elnath_net --all-targets -- -D warnings` | Passed with 0 warnings and 0 errors |
| `cargo fmt --all -- --check` | Passed with 0 differences |
| `python -I -B tools/audit_privacy.py` | Passed with 0 findings |
| `git diff --check` | Passed with 0 whitespace errors |
| `python -I -B tools/generate_architecture_map.py --check` | Exit 1, generated map is stale |

Rollup owns the architecture map, feature catalog, systems list and backlog refresh. Update the old missing-file and newest-checkpoint fallback descriptions, including the `load_zone` API comment, and rerun the map check there.

## Review Fix Verification

Tested commit `9d651f64b54f71ddd64b13889721b32806cd061d` on `343d15db59b62132069257ef03d99b3052515e06`, 2026-12-26 JST. Windows, CPU only, two Cargo jobs, two test threads, test and dev debug info off. This section supersedes the library-only import instructions and index deferral above.

### Recovery and movement

- With all writers stopped, run `elnath_server --import-solo --save <path>` before serving a solo atlas. The binary test checks refusal before each import, exit 0 on import, unchanged atlas bytes and successful UDP joins. After saving gift #5 and playing solo, retry #5 leaves four items. Gift #6 leaves three.
- Only a missing seat history starts at zero on import. The multi-seat regression checks both counters from the newest checkpoint and verifies that foreign and damaged histories remain untouched. Restore both files together for server recovery. The README, CLI help, recovery errors and `load_zone` documentation describe the offline path.
- Both crossing orders produce the same region, body, sequence, remaining hold, ledger and stride across tick and epoch wrap. The client keeps one pending acknowledgement inline and clears it when the link ends or a full state arrives. Protocol 12 is unchanged. Replacement worlds with the same endpoint and seed still need a fresh client pending Protocol 13.

### Performance and coding checks

A temporary debug microbenchmark timed 51 batches of 16,384 in-order stationary acknowledgements using `black_box` with a prebuilt input vector. Median and p95 batch times per acknowledgement were 57.56 and 62.70 ns before, 58.09 and 62.82 ns after. The buffer adds no hot-path heap allocation. Offline import reuses the existing checkpoint validator and file replacement path. No dependencies changed.

| Command | Result |
| --- | --- |
| `cargo test -j 2 -p elnath_net --all-targets` | Exit 0 across 31 targets, 220 passed, 0 failed, 11 ignored, 0 filtered out |
| `cargo fmt --all -- --check` | Exit 0, 0 differences |
| `cargo clippy -j 2 -p elnath_net --all-targets -- -D warnings` | Exit 0, 0 warnings, 0 errors |
| `python -I -B tools/audit_privacy.py` | Exit 0, 0 findings |
| `python -I -B tools/audit_provenance.py` | Exit 0, 898 crates and 58 assets audited, 0 errors |
| `python -I -B tools/generate_architecture_map.py --check` | Exit 0, map current |
| `git diff --check HEAD^ HEAD` | Exit 0, 0 whitespace errors |

The 11 ignored tests comprise eight live PostgreSQL cases, two release timing profiles and one sustained packet-loss soak. `ELNATH_DATABASE_URL` was unset, so the conditional database runner returned without executing SQL. The suite includes the solo/server digest round trip and wire byte checks. No GPU run or human playtest. Independent review of the revised head remains a rollup gate.
