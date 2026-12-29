# Stabilize the offer palms through the lift (W8-2, Pass 15 N42)

- Date: 2026-12-29 JST
- Tested commit: 804c27f46812371130dbd88b80a21d7711ecf99f
- Base: main at 190cb3639929b3c0aedb5ea19fe2ec6526383adf
- Host: Windows 11 x86_64 CPU workstation, debug

## Result

Deviation is the angle between a palm's normal (its local -Y) and the same palm's normal in the hold at phase 0.68. The matrix is 13 phases (0.56 to 0.68 in steps of 0.01), 2 hands and 3 leg fixtures (default, long, short).

The baseline exceeded the 8° stop-early limit, so the code was changed.

| Phase | 0.56 | 0.57 | 0.58 | 0.59 | 0.60 | 0.61 | 0.62 | 0.63 | 0.64 | 0.65 | 0.66 to 0.68 |
|---|---|---|---|---|---|---|---|---|---|---|---|
| Baseline deviation (degrees, both hands) | 10.230 | 7.969 | 5.968 | 4.254 | 2.845 | 1.745 | 0.945 | 0.422 | 0.131 | 0.028 | 0.000 |

| Measure | Before | After |
|---|---|---|
| Worst deviation in the matrix | 10.230° | 6.138° (40% lower) |
| Peak hand-bone step per 60 Hz frame, 3.6 s take | 1.205° | 1.205° |
| Peak palm step per 60 Hz frame, 3.6 s take | 3.744° | 3.744° |
| Peak hand-bone step per 60 Hz frame, 1.8 s take | 2.406° | 2.406° |
| Peak palm step per 60 Hz frame, 1.8 s take | 7.476° | 7.476° |

The largest wrist correction is 6.385°. It applies only between phases 0.46 and 0.66. Outside that window the pose is bit-equal to the baseline, including the hold and the release. Inside it, only the two hand bones differ. Hand centres stay on their own sides, and the gap between them is never more than 0.01 m smaller than in the baseline.

## Commands

Environment: `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, `RUSTC_WRAPPER=` (empty), `CARGO_PROFILE_DEV_DEBUG=0`, `RUST_TEST_THREADS=1`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bins ajian_gestures -- --test-threads=1` | 13 | 0 | 1 (ignored release timing profile) |
| `cargo test --locked -p elnath_client --bins gesture -- --test-threads=1` | 24 | 0 | 1 (ignored release timing profile) |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

## Callers checked

`sample_gesture` is called by `locomotion/gesture_track.rs`, which `locomotion.rs` drives. The `gesture` test filter ran the gesture track tests, the interruption test `moving_jumping_or_dodging_out_of_a_gesture_never_snaps`, the planted-soles and allocation tests, the wrist ownership test in `hand_pose.rs` and the live replay test. All passed.

## Limitations

- No GPU run and no human playtest or visual review.
- The figure checks use joint positions, not the character mesh, so finger or sleeve contact is not proven.
- Arm orientation does not depend on leg proportions, so the three leg fixtures give equal palm deviations. They differ only in hand positions.
- The full workspace test suite was not run. Release timing was not profiled.
- Shared indexes are left to the rollup owner.
