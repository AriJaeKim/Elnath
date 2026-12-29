# W12-2 - Street posies with honey blooms (Pass 19 A47)

- Date: 2026-12-29 JST
- Tested commit: e29805e963f8e2c7314b7871c69a2de4ba4798a8
- Base: origin/main at 23edcec3d7a98b7de229676f9f8bd987dc32d104
- Host: Windows 11 x86_64 CPU workstation (debug, debug info disabled)

## Commands

```powershell
$env:CARGO_BUILD_JOBS="1"; $env:CARGO_INCREMENTAL="0"; $env:RUSTC_WRAPPER=""; $env:CARGO_PROFILE_DEV_DEBUG="0"; $env:RUST_TEST_THREADS="1";
```

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `git fetch origin` | 1 | 0 | 0 |
| `git rev-parse HEAD origin/main` (before branching) | 1 | 0 | 0 |
| `cargo fmt --all -- --check` | 1 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | 1 | 0 | 0 |
| `cargo test --locked -p elnath_client --bins garden -- --test-threads=1` | 10 | 0 | 0 ignored, 1,298 filtered out |
| `python -I -B tools/audit_provenance.py` | 1 (898 crates, 60 assets) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | 2 (code and staged evidence) | 0 | 0 |
| `git diff --check origin/main..HEAD` | 2 (code and final head) | 0 | 0 |

Initial formatting and Clippy checks each flagged one issue, resolved by wrapping the sprig call and using fixed-size array chunks. The first evidence diff check flagged a trailing carriage return, corrected before push. The first test build stopped before running tests when disk space ran out compiling Bevy PBR (OS error 112). The retry passed after build-cache compression and disk cleanup.

## Callers checked

The street planter uses `posy()`. The facade uses `flower_box()`. The test `only_street_posies_replace_cream_with_honey` exercises both mesh builders directly. Only the centre and outer sprigs 1 and 4 change from cream to #FFA353. The posy has 504 honey vertices, 84 green and 336 of each pink. All 15 window sprigs retain their original ordered leaf and bloom colours.

## Performance and coding practices

Stock and updated posies both contain 420 triangles and 1,260 vertices. Every position and normal component matches the stock recipe bit for bit. The local constant reuses the two shared pink entries and adds no allocations, per-frame work or dependencies. The existing Bevy mesh builder and simulation boundary are unchanged.

## Limitations

No GPU capture, frame timing, human playtest, replay run or full client suite. Shared indexes, architecture map verification and independent blind review are reserved for rollup.
