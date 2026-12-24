# Performance Wave 1B: `elnath_net` tick, admission and file store

- Date: 2026-12-24 JST
- Tested commit: `a58dd529c85f1acdee9513db81b118926e02f30b`
- Baseline for timings: `d03e147f1c5165957ce09efc1d8559b0f89329c6`, which adds only the benchmark, the byte pins and the regenerated map
- Base: `origin/main` at `982e3945f0bd10f9d04d447f1665fd37cdfb0853`
- Host: Windows 11, Intel Core i7-11370H (4 cores, 8 threads), CPU only, rustc 1.100.1. Tests in debug, timings in release. Other builds were running throughout.

## Commands

Built with `CARGO_BUILD_JOBS=2`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -p elnath_net --no-fail-fast -- --test-threads=2` | 160 | 0 | 11: eight need PostgreSQL, two release profiles, one sustained loss soak |
| Of those: `race_model_check` | 18 | 0 | 0 |
| Of those: `wan_load_stress` | 1 | 0 | 1: `one_minute_soak_at_each_loss_rate` |
| Of those: `revocation_restart` | 3 | 0 | 0 |
| Of those: `restart_gift_process` | 1 | 0 | 0 |
| Of those: `convergence` | 1 | 0 | 0 |
| Of those: `net_perf` byte pins | 4 | 0 | 1: `profile_net`, run separately in release |
| `net_perf` byte pins in release, same production code | 4 | 0 | 1: `profile_net` |
| `net_perf` byte pins on the baseline: five debug and three release runs, each | 4 | 0 | 1: `profile_net` |
| `cargo fmt --all -- --check` | pass, exit 0 | | |
| `cargo clippy --locked -p elnath_net --all-targets -- -D warnings` | pass, exit 0 | | |
| `python -I -B tools/audit_provenance.py` | pass: 884 crates, 41 assets, 0 errors | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |

`live_postgres_when_configured` passes without a database by skipping its work, so its pass is not live evidence.

## Zero drift

`net_perf.rs` was committed before any production change. It pins the length and BLAKE3 hash of the protocol 9 messages, token user data, a revocation file, every revision of a store file, everything the clients of two seeded zones saw, and the atlas and seat number files one of them saved. Every pin passes unchanged. `PROTOCOL_ID`, `Cargo.lock`, the manifests, `elnath_sim` and `elnath_client` are unchanged. Production code has no `unsafe`. The counting allocator in `net_perf.rs` needs an `unsafe impl GlobalAlloc`, as in two existing tests.

## Before and after

`cargo test --release --locked -p elnath_net --test net_perf -- --ignored --nocapture --test-threads=1`, run from the two saved test programs in five alternating pairs with the order swapped each time. Host CPU load was 36 to 100% before each run. Each time is the median of the five runs' p50 or p95. Allocation counts were identical in all five runs. Bytes are the sum requested per call.

| Operation | Before p50 / p95 (µs) | After p50 / p95 (µs) | p50 | Allocations | Bytes |
|---|---:|---:|---:|---:|---:|
| Publish unchanged state, 4 seats | 6.0 / 7.2 | 3.6 / 4.3 | 1.7× | 12 → 0 | 260 → 0 |
| Publish unchanged state, 16 seats | 17.1 / 20.2 | 7.5 / 9.7 | 2.3× | 34 → 0 | 797 → 0 |
| Links update, 4 seats | 8.1 / 10.3 | 2.6 / 3.3 | 3.1× | 25 → 0 | 1664 → 0 |
| Links update, 16 seats | 10.0 / 13.2 | 3.7 / 5.7 | 2.7× | 25 → 0 | 1664 → 0 |
| `ZoneServer` tick, 4 seats | 111.6 / 233.5 | 101.2 / 219.0 | 1.1×, ranges overlap | 58.2 → 46.1 | 15880 → 15446 |
| `ZoneServer` tick, 16 seats | 943.4 / 1716.5 | 975.4 / 1735.3 | no measurable change | 282.8 → 248.8 | 88182 → 87144 |
| Atlas step and digest alone, 4 seats (`elnath_sim`, unchanged) | 89.6 / 191.3 | 85.1 / 199.5 | control | 42.3 | 15305 |
| Atlas step and digest alone, 16 seats (`elnath_sim`, unchanged) | 936.2 / 1760.4 | 927.1 / 1539.5 | control | 236.6 | 86074 |
| Tick minus atlas, 4 seats | see below | see below | not measurable | 15.9 → 3.8 | 575 → 141 |
| Tick minus atlas, 16 seats | see below | see below | not measurable | 46.2 → 12.2 | 2108 → 1069 |
| Whole server update, 4 seats | 245.9 / 418.6 | 220.5 / 384.4 | 1.1×, ranges overlap | 110.2 → 72.9 | 21501 → 19341 |
| Whole server update, 16 seats | 1540.4 / 2600.8 | 1395.1 / 2277.4 | 1.1×, ranges overlap | 443.5 → 383.7 | 124365 → 120965 |
| Token parse and verify, 1 key | 0.189 / 0.200 | 0.134 / 0.142 | 1.4× | 0 | 0 |
| Token parse and verify, 3 keys | 0.506 / 0.622 | 0.327 / 0.373 | 1.5× | 0 | 0 |
| Revocation check, 128 cutoffs | 0.255 / 0.283 | 0.055 / 0.059 | 4.6× | 0 | 0 |
| Revocation check, 4096 entries | 0.461 / 0.503 | 0.273 / 0.322 | 1.7×, ranges overlap | 0 | 0 |
| Revocation list encode, 4096 | 4594.8 / 6330.4 | 1548.5 / 2697.3 | 3.0× | 16143 → 4 | 2008791 → 541718 |
| Revocation list decode, 4096 | 11090.5 / 14789.6 | 2006.5 / 2621.1 | 5.5× | 20777 → 13 | 897248 → 344648 |
| Revocation list merge, 4096 unchanged | 1508.9 / 1795.6 | 397.8 / 434.9 | 3.8× | 556 → 0 | 308896 → 0 |
| Store repeated commit after 60+ changes | 883.4 / 1119.7 | 234.9 / 274.9 | 3.8× | 151 → 5 | 415940 → 38797 |
| Store repeated commit after 600+ changes | 3022.0 / 3973.0 | 279.7 / 477.5 | 10.8× | 551 → 5 | 1831179 → 204545 |
| Store snapshot after 60+ changes | 859.3 / 1222.5 | 268.9 / 338.2 | 3.2× | 151 → 98 | 415940 → 94109 |
| Store snapshot after 600+ changes | 3259.6 / 4733.5 | 448.4 / 1041.3 | 7.3× | 551 → 484 | 1831179 → 492593 |
| Store new commit after 60+ changes | 19994 / 28797 | 21341 / 59785 | no measurable change | 147.2 → 13.8 | 371891 → 32252 |
| Store new commit after 600+ changes | 27045 / 42429 | 20534 / 39485 | 1.3× | 553.8 → 13.7 | 2347116 → 196493 |

The message codec belongs to postcard inside Lightyear and Replicon and was not changed. Its p50 before and after: encode `Submit` 0.045 and 0.045 µs, `Pose` 0.047 and 0.047, `ZoneStamp` 0.045 and 0.045, `OwnerState` 0.450 and 0.458. Decode `Submit` 0.042 and 0.042, `Pose` 0.028 and 0.028, `ZoneStamp` 0.206 and 0.197, `OwnerState` 1.120 and 1.139. Encoding allocates nothing. Decoding allocates once for `ZoneStamp` and four times for `OwnerState`.

### History encode and decode

`cargo test --release --locked -p elnath_net --lib profile_history -- --ignored --nocapture`, five alternating pairs. Each pair started when CPU load averaged under 50%. The two-pass encoder is the same test code in both builds, so its row shows the host's drift.

| Changes | Operation | Before p50 / p95 (µs) | After p50 / p95 (µs) | p50 | Allocs + reallocs | Requested bytes | Peak bytes |
|---:|---|---:|---:|---:|---:|---:|---:|
| 10 | Two-pass encode (control) | 16.5 / 17.4 | 14.0 / 20.3 | 1.18× | 3 + 7 | 15296 | 4160 |
| 10 | Encode | 10.8 / 11.1 | 7.7 / 8.3 | 1.40× | 1 + 9 → 1 + 0 | 8184 → 4152 | 4096 → 4152 |
| 10 | Decode | 20.3 / 36.4 | 23.1 / 31.1 | 0.88× | 14 + 19 → 12 + 5 | 19496 → 7848 | 9584 → 6048 |
| 600 | Two-pass encode (control) | 887.5 / 1038.4 | 770.0 / 1059.4 | 1.15× | 3 + 15 | 555968 | 262208 |
| 600 | Encode | 420.7 / 632.9 | 390.8 / 553.0 | 1.08× | 1 + 15 → 1 + 0 | 524280 → 243328 | 262144 → 243328 |
| 600 | Decode | 1838.1 / 2369.7 | 1448.8 / 1879.9 | 1.27× | 402 + 49 → 400 + 17 | 1265952 → 497072 | 586728 → 358184 |
| 3600 | Two-pass encode (control) | 4793.1 / 6346.9 | 4480.5 / 6160.9 | 1.07× | 3 + 17 | 2128832 | 1048640 |
| 3600 | Encode | 2930.9 / 3639.4 | 2528.7 / 3404.2 | 1.16× | 1 + 17 → 1 + 0 | 2097144 → 1459328 | 1048576 → 1459328 |
| 3600 | Decode | 9083.5 / 12570.2 | 8478.3 / 11540.8 | 1.07× | 2400 + 61 → 2398 + 22 | 6758880 → 3094192 | 3056808 → 2209832 |

The control moved almost as much as most rows, so these times show no clear speedup. The allocation counts are exact. Seven earlier pairs without the load limit were discarded for timing: the host was mostly at 100% CPU and the control itself moved by up to 2×. Commits no longer call `encode`. They splice into the kept image, which is where the store gains above come from.

## Callers checked

- `elnath_server`: `restart_gift_process` and `revocation_restart` run the real binary over UDP, with saves, seat numbers and the revocation file.
- `ZoneServer` tick, publish and links: `convergence`, `wan_load_stress`, `udp`, `bridge_state`, `zone_prefetch`, both gift tests and the `net_perf` zone sessions. `refreshed_state_equals_a_built_one_and_is_sent_only_when_it_changed` compares the reused owner state with the original construction on 900 ticks.
- Tokens and revocations: `seat_tokens`, `seat_revocation`, `seat_recovery`, `private_netcode_login` and new unit tests against the replaced encoders.
- `FileTransactionalStore`: `transactional_persistence` and new unit tests for refusals, damage, a second writer and a removed file. No shipped binary uses this store.

## Limitations

- The atlas step and digest in `elnath_sim` take about 80% of the 4-seat tick and nearly all of the 16-seat tick. No change inside `elnath_net` can speed up the tick much further.
- The profile times the tick and the bare atlas in separate loops, so their difference mixes in cache effects and host noise. At 16 seats its p50 ranged from -601 to 89 µs. Only its allocation counts are used.
- A new store commit still writes and syncs the whole file, and disk time dominates it. Each store handle now keeps the file and its decoded history in memory, up to the 16 MiB file cap plus the history.
- `History::encode` at 3,600 changes requests less in total but peaks 39% higher, because it reserves the buffer up front.
- The clients in the profile are in process. No WAN, no larger player count and no live PostgreSQL run. `elnath_client` was not built or tested.
- No GPU run or human playtest. Neither applies to this change.
