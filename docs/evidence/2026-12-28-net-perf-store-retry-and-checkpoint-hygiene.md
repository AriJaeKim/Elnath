# Bounded repair retries and checkpoint durability

- Date: 2026-12-28 JST
- Tested commit: fc455bb47873de45540a5315312f46a1d735647d
- Base: `origin/main` at `afea0127688a46535333d012590c750f0983562b`
- Host: Windows 11 Home, Intel Core i7-11370H, unoptimized dev and test profiles

## Commands

```powershell
$env:CARGO_BUILD_JOBS='1'
$env:CARGO_INCREMENTAL='0'
$env:RUSTC_WRAPPER=''
$env:CARGO_PROFILE_DEV_DEBUG='0'
$env:CARGO_PROFILE_TEST_DEBUG='0'
$env:RUST_TEST_THREADS='1'
```

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_net --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_net --all-targets` | 270 (exit 0, 32 targets) | 0 | 12 ignored (8 live PostgreSQL tests, 3 release timing profiles, 1 sustained-loss soak) |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 898 crates and 60 assets | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), zero findings | 0 | 0 |
| `git diff --check` | pass (exit 0) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

## Performance pass

| Measure | Base | Tested commit |
|---|---:|---:|
| Worker calls per accepted request | 5 | 5 |
| PostgreSQL transaction attempts | 25 | 5 |
| Scheduled backoff | 1,500 ms | 1,000 ms |
| File syncs per new file-store history, excluding directory sync | 2 | 1 |

For a persistent serialization conflict under the default settings, a temporary Rust probe compiled the two revisions' `commit` and `with_retries` loops with their default settings, a transaction that always returned a retryable `Unavailable`, and counters in place of waits. The initial probe needed a scope adjustment for the extracted `pub(super)` constant at the temporary crate root. The base scheduled five rounds of 10 + 20 + 30 + 40 ms inside 100 + 200 + 300 + 400 ms of worker pauses. The worker now owns the entire queued request budget, including SQLSTATE 23505 conflicts. The unit tests check the default schedule, oversized settings, and a single PostgreSQL attempt with no inner sleep. Standalone calls retain five attempts and up to 100 ms of conflict backoff. Database time and later `RepairCommits` resubmissions fall outside this per-request measure.

The file sync count follows the write path. `stage` no longer syncs an incomplete temporary file. `replace` still syncs the sealed file before rename and syncs the parent directory on Unix. A crash before rename can leave an unrecognizable temporary, which the existing conservative sweep preserves. Atlas, seat and mark writes retain all their durability barriers.

## Callers checked and good coding practices

- `CommitWorker` calls `TransactionalStore::commit_attempt`. Tests cover bounded conflicts, cancellation, permanent refusals, and uncertainty until a later lookup settles the outcome. The existing worker disconnect tests exercise real driver calls against `FakePg`.
- `PgStore` caches fixed write statements per connection using the existing `postgres` driver. The prepared lookup test checks reuse, reconnect after a lost COMMIT reply, one durable receipt and three posting legs. No new dependency or simulation tick work.
- `FileTransactionalStore` tests inject errors after staging and sealing, reopen the original history, then compare the successful reversal with canonical Schema 1 bytes.
- `SeatFile::commit` and `load_zone` exercise an interrupted atomic atlas replacement. The test checks Protocol 13, Atlas Schema 1, the pending `<save>.mark` fence, byte-identical restore of the intended generation and refusal of a later rollback.

## Limitations

Live PostgreSQL, index refresh (including architecture map generation and verification), and independent blind review are deferred to rollup. The protocol fake does not execute SQL, constraints, locks or triggers. No physical power loss, wall-clock database benchmark, GPU run or human playtest was performed. This slice changes no rendering, wire layout, save encoding or replay rules.
