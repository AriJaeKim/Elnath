# W10-1 - Four resolved swings on the solo practice board

- Date: 2026-12-29 JST
- Tested commit: 0a890f8de8960c6885e57d92cb5f0a778baeb181
- Base: origin/main at 23edcec3d7a98b7de229676f9f8bd987dc32d104 after `git fetch origin`
- Host: Windows 11 x86_64 CPU workstation, unoptimized dev and test profiles

## Commands

```powershell
$env:CARGO_BUILD_JOBS="1"; $env:CARGO_INCREMENTAL="0"; $env:RUSTC_WRAPPER=""; $env:CARGO_PROFILE_DEV_DEBUG="0"; $env:RUST_TEST_THREADS="1"
```

| Command | Passed | Failed | Skipped |
|---|---:|---:|---:|
| `cargo fmt --all -- --check` | 1 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | 1 | 0 | 0 |
| `cargo test --locked -p elnath_client --bins practice -- --test-threads=1` | 24 | 0 | 0 ignored, 1287 filtered out |
| `python -I -B tools/audit_provenance.py` | 1 (60 assets, 898 crates) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | 2 (code, then staged evidence) | 0 | 0 |
| `git diff --check origin/main..HEAD` | 1 (code commit) | 0 | 0 |

## Callers checked

- `Bout::tick` records the current outcome and retains three earlier outcomes. Tests cover both guard orders, repeated blocks, fifth-swing eviction, guard toggles, buffered input, intermediate and final misses, incoming cues, Down and restoration.
- `board` and `refresh` exercise ordered English and Japanese rows, HP and key hints, redraws, hiding and showing the board, and replacement with a new region's bout. The panel grows upward by 66 px with the same 296 px text width and key hint placement.
- Performance pass. The feature catalog records zero warm refresh allocations before this change. The allocation counter measured zero across 60 steady frames and zero across changing warm frames including eviction and hide/show. Locale reload is outside the warm measurement.
- Good coding practices pass. Existing localization, row buffers and practice resolution are reused without new dependencies. The live key test checks equal simulation ticks and digests and verifies replay.

## Limitations

CPU tests only. No GPU capture, human layout check or full unfiltered suite. Shared index updates, architecture map verification and independent blind review belong to the wave rollup.
