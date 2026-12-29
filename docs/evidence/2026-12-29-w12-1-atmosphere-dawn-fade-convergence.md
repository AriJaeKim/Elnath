# W12-1 Weather convergence at seeded dawn boundaries

- Date: 2026-12-29 JST
- Tested commit: 31ebbf52f0f4d0202514ac944652c91413c7be4c
- Base: origin/main at 23edcec3d7a98b7de229676f9f8bd987dc32d104
- Host: Windows 11 x86_64 CPU workstation, unoptimized dev and test profiles

## Commands

PowerShell settings for verification were `$env:CARGO_BUILD_JOBS="1"; $env:CARGO_INCREMENTAL="0"; $env:RUSTC_WRAPPER=""; $env:CARGO_PROFILE_DEV_DEBUG="0"; $env:RUST_TEST_THREADS="1";`. Cargo reused a local build cache through `CARGO_TARGET_DIR` for Clippy and tests.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `git fetch origin` | pass (0) | 0 | 0 |
| `git rev-parse origin/main HEAD` | pass (0), both matched the base before branching | 0 | 0 |
| `cargo fmt --all -- --check` | pass (0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bins atmosphere -- --test-threads=1` | 42 | 0 | 0 ignored, 1266 filtered out |
| `python -I -B tools/audit_provenance.py` | pass (0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (0) before and after staging evidence | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | fail (1), stale test index and line references | 0 |

## Callers checked

`seeded_night_fronts_converge_to_a_fresh_dawn` exercises the two paths used by `ease` directly through `Front::settled` and `Front::advance`. The test samples `WorldClock::at` one tick before and at each of eight day boundaries for seeds 0 through 63. All 512 boundaries passed, covering all 16 ordered weather pairs including Storm to Clear for seed 1 from day 7 to 8.

Both views showed Dawn immediately. The continuing view kept the previous weather at zero elapsed time and the fresh view held the dawn target throughout. Cloud, both rim components, rain, wetness and drift stayed finite and within endpoint bounds to 1e-6. Changed weather was between states at 900 ms. Both views matched exactly after 36 steps of 50 ms and remained unchanged on step 37.

## Limitations

Runtime performance measurements are N/A for an inline test with no production or dependency changes. No GPU run or human playtest was performed. The rollup owner handles shared index regeneration and independent review before integration.
