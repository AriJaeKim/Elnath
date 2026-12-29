# W8-5 Civics notice posting class

- Date: 2026-12-29 JST
- Tested commit: ec6a1c32234b9602a64065a833d7920272ca309d
- Base: origin/main at 190cb3639929b3c0aedb5ea19fe2ec6526383adf
- Host: Windows 11 x86_64 CPU workstation, debug profile without debug info

## Commands

```powershell
$env:CARGO_BUILD_JOBS="1"; $env:CARGO_INCREMENTAL="0"; $env:RUSTC_WRAPPER=""; $env:CARGO_PROFILE_DEV_DEBUG="0"; $env:RUST_TEST_THREADS="1"
```

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `git fetch origin` | pass (exit 0) | 0 | 0 |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bins civics -- --test-threads=1` | 19 | 0 | 0 ignored, 1279 filtered out by name |
| `python -I -B tools/audit_provenance.py` | 0 | fail (exit 1), two locale hashes | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), implementation and staged evidence | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | fail (exit 1), stale shared map | 0 |

## Callers checked

The panel test selects the first and last cards on a full board and opens details through Confirm. Eight cases exercise DisplayState::render with Player and TownDesk in en-US and ja-JP. Exact comparisons cover the posting class, full 20-digit notice ID and kind, reward and expiry. Both Fluent files have the same 68 keys. Resident retains the generic heading. The display uses no actor number and makes no claim about who made or repaired anything.

Performance check: cached heading lengths grew from 14 to 37 or 42 ASCII columns in English and from 16 to 39 or 49 in Japanese. All fit the 52-column limit and existing 256-byte buffer. The warmed full-board allocation test passed. The change uses the existing Fluent cache and leaves simulation and journal code unchanged.

## Limitations

The rollup owner must regenerate the shared architecture map, update shared indexes and refresh these SHA-256 entries in `assets/PROVENANCE.json` before rerunning the failed gates. Those files are outside slice ownership.

- `assets/locales/panels/civics.en-US.ftl` uses `71b12f8c18a415453c752b5e7c9b6a80594707b8436f1a01502541cef108bf21`.
- `assets/locales/panels/civics.ja-JP.ftl` uses `5dc1e42adae1ce2e71754f9dc74f123840e961cae69c70e207a5cb50630930a8`.

No GPU run, human playtest, frame timing, full workspace suite or independent blind review was performed in this slice.
