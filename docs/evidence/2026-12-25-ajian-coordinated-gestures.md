# Coordinated full-body gestures ported from Ajian Motion

- Date: 2026-12-25 JST
- Tested commit: `25651b821f6c5cab255c43996c8213ab22c8f3d5`
- Base: `origin/main` at `436fc0ecb4ec44ce3a887d5b32eca71f45c82a02`
- Host: Windows 11, i7-11370H, 31.8 GB RAM. No GPU run.

## Commands

Cargo ran with `CARGO_BUILD_JOBS=1` and `CARGO_PROFILE_DEV_DEBUG=0`. RAM use was 45% before the builds.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -p elnath_client ajian_gestures -- --test-threads=2` | 10 | 0 | 1: release timing profile |
| `cargo test --locked -p elnath_client --no-fail-fast -- --test-threads=4` | 460 | 0 | 16: 14 need Vulkan, one needs an audio output, one is the timing profile |
| Release harness, `cargo test --release --offline -- --include-ignored --nocapture --test-threads=1` | 11 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | | |
| `cargo fmt --check` | pass, exit 0 | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B tools/audit_provenance.py` | pass, exit 0: 884 crates, 42 assets, 0 errors | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |

## Performance pass

Median of nine rounds of 200,000 samples per gesture, on one thread with no build running.

| Gesture | Median µs/pose | Range | Heap allocations |
|---|---|---|---|
| Turn and wave | 0.675 | 0.668–0.689 | 0 |
| Bow | 0.477 | 0.468–0.488 | 0 |
| Weight shift and look | 0.476 | 0.472–0.485 | 0 |
| Two-hand offer | 0.485 | 0.477–0.493 | 0 |

The timing comes from a small throwaway crate that compiled the committed `ajian_gestures.rs` against the locked `glam` 0.33.12, not from a release build of `elnath_client`. It covers sampling only, not applying the pose to a rig.

`sampling_never_allocates` also passes in the client's own test build. It counts heap allocations on the calling thread.

## Continuity

Peak joint speed, and the largest change in a joint's angular velocity between two frames at 60 Hz, over all 19 bones. The test also samples at 1920 Hz to catch snaps between frames. Limits are 6.5 rad/s and 1.3 rad/s.

| Gesture | Default length | Peak rad/s | Change rad/s | Peak at 1.8 s | Change at 1.8 s |
|---|---|---|---|---|---|
| Turn and wave | 3.2 s | 4.13 | 0.30 | 5.86 | 0.88 |
| Bow | 3.2 s | 1.36 | 0.06 | 2.42 | 0.18 |
| Weight shift and look | 4.0 s | 0.68 | 0.03 | 1.50 | 0.14 |
| Two-hand offer | 3.6 s | 1.94 | 0.34 | 3.88 | 1.17 |

Planted ankles move less than 0.1 mm for two leg proportions. A 180-tick seed 42 session has the same digest with and without sampling.

## Good coding practices pass

- One new file and one `mod` line. No new dependency, `unsafe` outside the test-only allocation counter, or change to the simulation, protocol, saves or `Cargo.lock`.
- Inputs are clamped or replaced once in `sanitized`. Clippy with `-D warnings` rejects the `dead_code` expectation once everything has a caller, so it cannot go stale.
- The MIT notice is in [`NOTICE`](../../NOTICE). No upstream character, viewer, clip or binary was committed.

## Callers checked

None exist. `main.rs` only declares the module, so the feature is listed as **Not wired**.

## Limitations

- Nobody has reviewed the motion on a character. A stick-figure plot was the only visual check.
- The feet assume a flat floor and a standing start.
- `sample_gesture` returns shoulder and neck turns. Rigs without those optional bones need a caller to fold them into the parent.
- The 14 Vulkan tests and the audio test did not run.
