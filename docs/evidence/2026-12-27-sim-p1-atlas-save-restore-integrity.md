# Atlas save integrity after the first tick

- Date: 2026-12-27 JST
- Tested commit: `7b364d12894007b6f10d33a30ef4b644bd2f8d71`
- Base: `origin/main` at `381e1538fe937ecc36a7c8afc6c1146b7e7f8814`
- Host: Windows 11, Intel Core i7-11370H, CPU only, unoptimized profiles without debug symbols. Two build jobs and one Rust test thread.

## Failure and repair

Atlas Schema 1 omits untouched subsystems. The typed `RegionDelta` used for
digest verification serialized every present memory bank or order book.
The population checks accepted empty values. After actor admission cleared
the occupied region's cached JSON, both `Simulation::delta` and
`Simulation::encoded_delta` omitted those values. Restore still installed
the original atlas hash. The next save paired that hash with a shorter payload.

A temporary probe used seed 8, the two-resident hamlet, one actor and one
idle tick. Each mutation was sealed with its own correct digest. The new
rejection test failed on the original code because restore accepted the
explicitly empty bank.

| Input | Bytes | Before | After |
|---|---:|---|---|
| Canonical save, both fields omitted | 1,114 | Identical resave | Identical resave |
| Added `"npc_memories":{"residents":{}}` | 1,146 | Resaved as 1,114 bytes, next restore returned `Atlas digest mismatch` | Rejected on first restore |
| Added default `order_book` | 1,217 | Resaved as 1,114 bytes, next restore returned `Atlas digest mismatch` | Rejected on first restore |

`Atlas::restore` now checks all region deltas, including dormant ones, with
the encoders' existing emptiness predicates before caching the verified hash.
The writer and schema are unchanged. Omitted fields and populated banks
with memories for only one resident survive two restores with identical
save bytes and matching cached and uncached digests. The negative test also
covers preallocated empty rings and a memory recorded after the region tick.

## Commands

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_sim --all-targets` | 520 | 0 | 20 ignored (9 profiles, 11 extended sweeps and limit tests) |
| `cargo test -p elnath_net --test persistence one_seat_solo_server_solo_preserves_digest -- --exact` | 1 | 0 | 0 ignored, 1 filtered by name |
| `python -I -B tools/audit_save_compat.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 | 0 |
| `git diff --check` | pass (exit 0) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | fail (exit 1) | 0 |

The simulation totals cover 35 test targets. Individual outcomes and the sums of the target summaries agree.

## Callers checked

- `post_tick_atlas_round_trips_omitted_and_sparse_memories` and
  `post_tick_atlas_rejects_empty_subsystems_and_invalid_memories` exercise
  the save, digest and restore paths. The four `atlas_codec` seed fixtures
  retained their pinned bytes and digests.
- `terminal_and_journal_resume_each_others_commits` checks the terminal
  journal in both directions. The separate headless solo-to-server-to-solo
  test exercises the desktop Atlas loader and compares replay and save bytes.
- The compatibility audit passed with Atlas Schema 1, checkpoint schema 5
  and protocol 13. Privacy reported zero findings.

## Performance and limitations

The restore check reuses the existing region traversal and allocates no
buffers. It adds no work to simulation ticks or saves. A temporary local
probe timed 101 restores of the canonical fixture per version using a cloned
bundle. Median and p95 were 1,031 and 1,787 microseconds before, 1,114 and
1,530 after. These unoptimized samples include bundle cloning and host load.
They do not establish a speedup.

The architecture map check reported a stale index. All four index updates
and independent review are deferred to rollup. No GPU run or human playtest
was performed.
