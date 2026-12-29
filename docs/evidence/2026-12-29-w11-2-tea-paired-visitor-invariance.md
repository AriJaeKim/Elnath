# W11-2 paired solo tea histories (Pass 18 F46)

- Date: 2026-12-29 JST
- Tested commit: 413d8442437c84986b49e1c43678fc6dd945f230
- Base: origin/main at 23edcec3d7a98b7de229676f9f8bd987dc32d104
- Host: Windows 11 x86_64 CPU workstation, unoptimized test profile

## Commands

```powershell
$env:CARGO_BUILD_JOBS="1"; $env:CARGO_INCREMENTAL="0"; $env:RUSTC_WRAPPER=""; $env:CARGO_PROFILE_DEV_DEBUG="0"; $env:RUST_TEST_THREADS="1"
```

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `git fetch origin` | pass (exit 0) | 0 | 0 |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bins live::tests -- --test-threads=1` | 75 | 0 | 0 ignored, 1233 filtered out |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/audit_privacy.py` (code and staged evidence) | pass (exit 0 each) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | fail (exit 1), stale shared map | 0 |

## Callers checked

`live::tests::paired_tea_histories_preserve_each_visitors_solo_play` exercises the solo RegionPlugin through four independent Bevy apps per run. All nine ordered pairs of Stay (110), Decline (000) and Leave (100) run in both visitor update orders. Each visitor has a control that receives the same frames and W input without T.

Each checkpoint samples input at 0 ms and advances 17 ms. W cancels tea without moving at tick 2, then moves the actor on tick 3. After release, a fresh T starts tea on both visitors while both controls stay idle. All 144 visitor/control comparisons across the four checkpoints cover tick, inventory, simulation digest, journal changes, atlas digest, save bytes and replay of both apps.

## Performance and coding practices

Runtime performance metrics are N/A because only an inline test changed. The test reuses the solo client, manual frame and input helpers and `assert_same_play`. No production code, dependencies or save formats changed.

## Limitations

The rollup owner will regenerate the shared map for the added test and update the shared indexes. Independent blind review remains pending. No connected session, GPU run or human playtest was performed.
