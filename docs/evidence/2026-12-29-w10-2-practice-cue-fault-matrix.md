# Wave 10 W10-2 — Practice contact delivery faults (Pass 17 F45)

- Date: 2026-12-29 JST
- Tested commit: 8a482fce3fce3c6ff792f01f3072b0269e67a3be
- Base: origin/main at 190cb3639929b3c0aedb5ea19fe2ec6526383adf
- Host: Windows 11 x86_64 CPU workstation, unoptimized dev and test profiles

## Commands

```powershell
$env:CARGO_BUILD_JOBS="1"; $env:CARGO_INCREMENTAL="0"; $env:RUSTC_WRAPPER=""; $env:CARGO_PROFILE_DEV_DEBUG="0"; $env:RUST_TEST_THREADS="1"
```

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `git fetch origin` | pass (exit 0) | 0 | 0 |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0, confirmed from cache) | 0 | 0 |
| `cargo test --locked -p elnath_client --bins practice -- --test-threads=1` | 22 | 0 | 0 ignored, 1276 filtered out by name |
| `python -I -B tools/audit_provenance.py` | pass (exit 0, 60 assets and 898 crates) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, before and after staging evidence) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | fail (exit 1, stale test index) | 0 |

## Callers checked

The clean client used unmodified delivery. In twelve isolated clients, the test intercepted writes around FixedUpdate `fight`, numbered contacts before delivery and associated forwarded message IDs with those positions. A Last-schedule reader observed 3 contacts after omission, 5 after duplication and 5 after omission followed by two copies after result four. Each mode ran once at each position. The two guards admit two kind-only matchings. Replacing guard 3 with guard 4 preserves the kinds but leaves no position-and-kind matching.

On each HP change the test read the stock `refresh` result row that frame. Light and heavy hits left 50 and 35 HP, then guarded hits left 33 and 30. Every fault run matched the clean final tick and digest and passed `assert_replay`.

## Limitations

Performance metrics are N/A because only test code changed. The existing allocation test passed. The tests reuse Bevy messages and the existing client and journal helpers without new dependencies. The rollup owner must regenerate the shared map, update the other indexes and obtain independent review before integration. No full workspace suite, GPU run, listening test or human playtest was performed.
