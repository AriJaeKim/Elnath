# W9-2 (Pass 16 F43) Three crossings leave the last departure ambiguous

- Date: 2026-12-29 JST
- Tested commit: 5d97b1820ca8a30c2ac5d1d60041f982bd2ff06a
- Base: origin/main at 190cb3639929b3c0aedb5ea19fe2ec6526383adf
- Host: Windows 11 x86_64 CPU workstation, unoptimized test profile

## Commands

```powershell
$env:CARGO_BUILD_JOBS="1"; $env:CARGO_INCREMENTAL="0"; $env:RUSTC_WRAPPER=""; $env:CARGO_PROFILE_DEV_DEBUG="0"; $env:RUST_TEST_THREADS="1";
```

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_sim --lib expedition -- --test-threads=1` | 8 | 0 | 0 ignored, 288 filtered out by name |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | fail (exit 1), stale test index | 0 |

## Callers checked

`three_crossings_hide_the_last_departure_even_with_final_places` restores the same ridge delivery with both actors in Town for AAA, AAB, ABA, ABB, BAA, BAB, BBA and BBB. All 24 fresh calls to `Expedition::submit` returned progress. Both seats' places matched the table before and after the third crossing. Four last departures were from Town and four from FarSign. All eight final `BridgeState` values matched.

B left Town last in AAB. A left FarSign last in ABA. Both ended with A in Town and B at FarSign. For each history, snapshot and restore reproduced its board and both complete private packs, including operation IDs.

## Limitations

- Performance pass: N/A for runtime metrics. Only inline tests changed. No GPU run or human playtest.
- Good coding practices: reused the existing depot, turn and restart helpers and authoritative replay path. No new dependencies. The rollup owner handles shared index regeneration and independent review before integration.
- The ambiguity concerns the public board and final places. Full private packs are compared only within each history across restart.
