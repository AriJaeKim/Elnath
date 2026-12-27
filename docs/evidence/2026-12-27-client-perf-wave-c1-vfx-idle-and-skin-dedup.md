# Client Efficiency Wave C1 — idle particles and shared skin weights

- Date: 2026-12-28 JST (2026-12-27 wave)
- Tested commit: `d1e2bf13849e6fb4e8a0c5694ea505b83b86288c`
- Base: `origin/main` at `f5a696f6e2537770e0a302d1ed28c47be7b6c7d3`
- Host: Windows, Intel Core i7-11370H, unoptimized dev and test profiles

## Commands

Each Cargo invocation passed the host gate before starting (RAM at most 85%,
CPU at most 90%, at least 20 GiB free). The initial CPU reading was 100%, so
the build waited. PowerShell environment for the checks was

```powershell
$env:CARGO_BUILD_JOBS='1'
$env:RUSTC_WRAPPER=''
$env:CARGO_PROFILE_DEV_DEBUG='0'
$env:CARGO_PROFILE_TEST_DEBUG='0'
$env:RUST_TEST_THREADS='1'
```

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client vfx` | 17 | 0 | 0 ignored, 1,048 filtered out |
| `cargo test -p elnath_client --bin elnath_client avatar::skin_tests` | 6 | 0 | 0 ignored, 1,059 filtered out |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), zero findings | 0 | 0 |
| `git diff --check` | pass (exit 0) | 0 | 0 |
| `git diff --check HEAD^ HEAD` | pass (exit 0) | 0 | 0 |

## Performance and callers checked

Baseline counts follow from the original loops on the same inputs. Test-only
counters measure the new counts.

| Operation | Before | After |
|---|---:|---:|
| Idle slot visits over 60 steps and 60 batch builds | 512 × (1 + 3) × 60 = 122,880 | 0 |
| Read-only weight row checks for 16 rigs sharing two primitives | 16 × (42,464 + 4) = 679,488 | 42,468 |

- `idle_pool_skips_slots_and_resumes_after_hit_stop` counts visits before
  and after a burst. An active frame visits 2,048 slots. The empty pool
  consumes a freeze tick, holds a full pool for the remaining tick and
  resumes motion. The existing allocation and replay tests passed.
- The Bevy `emit`, `step`, `draw` chain hides previously visible sheets
  on expiry and region clear. Subsequent idle draws skip sheet iteration.
- `shared_rigs_check_each_primitive_once_and_repair_later_corruption`
  exercises `avatar::normalize_skins` without dirtying valid meshes. A Bevy
  modification event for the same asset triggers one failed row check and
  repairs all four rows, including NaN, infinity, negative, zero and
  overflowing weights. The existing normalizer repairs invalid values in
  place and has no whole-mesh rejection error.

## Good coding practices and limitations

The Bevy mesh asset identifies the imported primitive's weight buffer.
Normalization reads no skeleton data. The system clears its local set each
run and retains capacity, growing only for larger batches of distinct assets.
Rigs added in later updates are checked again. No dependency, simulation,
journal or save format changed.

Only focused CPU tests ran. No full workspace suite, GPU timing, hidden GPU
run or human playtest was performed. Index refresh, architecture map generation
and verification, and independent blind review are deferred to rollup.
