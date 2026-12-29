# W13-3: craft pinch continuity across the loop boundary (Pass 20 A49)

- Date: 2026-12-29 JST
- Host: Windows 11 x86_64 workstation
- Toolchain: rustc 1.100.1, Python 3.14.7
- Base SHA: `258538e0791333f6c1ee91cfd2964e6789a25eb8`
- Tested SHA: `78b3c2d5221b48d86783367b780c77dffdf7c4d9`
- Change: one inline test in `crates/elnath_client/src/hand_pose.rs`. No production code changed.

## What the test checks

`craft_pinch_repeats_without_wrist_kick` covers `TeaLeaf` (precision preset) and
`Blade` (grip preset). It selects each preset with `Layer::presets` and samples
`Layer::target` at `t = k / 32` seconds for `k` in `0..16`, and at `t + 0.5`.

- All 32 `(t, t + 0.5)` pairs match on every digit angle within `1e-4` degrees.
- All 64 sampled wrists equal the selected preset's wrist.
- Index curl is greater at `t = 0.25` than at `t = 0.0` for both items.

No frozen pinch, wrong preset or wrist excursion was found.

## Commands and results

Cargo ran with a shared target directory and `CARGO_BUILD_JOBS=2`.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass |
| `cargo test --locked -p elnath_client --bins craft_pinch_repeats_without_wrist_kick -- --test-threads=2` | 1 passed, 0 failed, 0 ignored, 1319 filtered out |
| `cargo test --locked -p elnath_client --bins hand_pose -- --test-threads=2` | 18 passed, 0 failed, 0 ignored, 1302 filtered out |
| `python -I -B tools/audit_provenance.py` | pass, 60 assets, 898 crates, 0 errors |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings |
| `git diff --check origin/main..HEAD` | pass |
| `git diff --name-only origin/main..HEAD` | `crates/elnath_client/src/hand_pose.rs` only |

No checks in this list were skipped. The full workspace test suite and a human
playtest were not run.

## Callers checked

- `Layer::advance` calls `Layer::presets` and `Layer::target` for each hand.
- The production caller of `Layer::advance` is in
  `crates/elnath_client/src/locomotion.rs`, which advances the hand layer each
  simulation step.

The test samples `target` directly. It does not cover the damping that `advance`
applies when it moves a hand toward that target.
