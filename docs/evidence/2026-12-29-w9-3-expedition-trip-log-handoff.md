# W9-3 H42 ordered bridge crossings across save handoffs

- Date: 2026-12-29 JST
- Tested commit: 0d77acc6e458e9e9f05ccd69b80e03f7f6dcfd0e
- Base: origin/main at 190cb3639929b3c0aedb5ea19fe2ec6526383adf
- Host: Windows 11 x86_64 CPU workstation, debug profile without debug symbols

## Commands

PowerShell settings for verification

```powershell
$env:CARGO_BUILD_JOBS="1"; $env:CARGO_INCREMENTAL="0"; $env:RUSTC_WRAPPER=""; $env:CARGO_PROFILE_DEV_DEBUG="0"; $env:RUST_TEST_THREADS="1"
```

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `git fetch origin` | pass (exit 0) | 0 | 0 |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_sim --test expedition -- --test-threads=1` | 21 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0, 60 assets and 898 crates) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, before and after staging evidence) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | fail (exit 1, stale test index and call sites) | 0 |

## Callers checked

`ordered_crossings_reconcile_across_terminal_and_journal_handoffs` uses four fresh saves. Each records a closed crossing, verifies the replayed rejection and unchanged clock and places, then opens the bridge via ridge. The terminal and `Journal::play` each drive two accepted crossings, swapping halves on the second run of each order. The terminal starts as A, so two switches select A and one selects B.

`Journal::open` and `Game::retry` recover each crossing. Both AABB and BBAA produce four ordered transitions, one outbound and one return per actor, equal final ticks and both actors in town. A final reopen preserves tick, places and digest. Digest equality is checked only within each order.

## Limitations

- Performance pass N/A for runtime metrics. The integration test adds no production code, save fields or hot-path allocations.
- Good coding practices and domain alignment use the existing terminal fixture and authoritative Journal without new dependencies. The rollup owner must regenerate and check the shared architecture map and update the other shared indexes. Independent blind review is pending before rollup.
- No desktop, GPU, human playtest or full workspace test run. Trip rows and totals exist only in the test.
