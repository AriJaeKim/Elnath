# The last gesture of a line comes down 120 ms early

- Date: 2026-12-31 JST
- Tested commit: 999ebe4251b3fb1b28665d957b6b62d1155b998b (rebased from 6a41fb09b760310f2c44161446278c6d5719f814 onto main; `gesture_track.rs` and `conversational_hands.rs` bit-identical, only `docs/ARCHITECTURE_MAP.md` regenerated)
- Base: main at 9c9c9c473b22ae84c3c4f899552616c581a7553c
- Host: Windows 11, CPU only, debug build. `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`

## Commands

| Command | Passed | Failed | Ignored |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | none |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | none |
| `cargo test -p elnath_client --bin elnath_client gesture_track -- --test-threads=2 --nocapture` | 17 | 0 | 0 (1510 filtered out) |
| `cargo test -p elnath_client --bin elnath_client conversational_hands -- --test-threads=2 --nocapture` | 11 | 0 | 0 (1516 filtered out) |
| `cargo test -p elnath_client --bin elnath_client speech -- --test-threads=2` | 8 | 0 | 0 (1519 filtered out) |
| `cargo test -p elnath_client --bin elnath_client spoken -- --test-threads=2` | 2 | 0 | 0 (1525 filtered out) |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | none |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, 0 findings) | 0 | none |

The full `elnath_client` and workspace suites were not run.

## Measurements

`a_long_last_stroke_is_down_early_without_a_wrist_jump` samples `sample_final` for seven hand shapes, both lead hands and five qualifying strokes (duration/span 0.86/1.1, 1.3/1.3, 1.5/1.5, 0.86/2.5 and 4/4 s), from start to end, rise included. The wrist step is the angle between successive shown wrist rotations. The weight is the largest of the four joint blends from 120 ms before the end onwards.

| Sample rate | Wrist step per sample | Wrist step per 1/60 s | Weight, new | Weight 120 ms before the end, unchanged recovery |
|---|---|---|---|---|
| 30 Hz | 8.591° | 4.295° | 0.000000 | 0.208239 |
| 60 Hz | 4.326° | 4.326° | 0.000000 | 0.208239 |
| 120 Hz | 2.166° | 4.333° | 0.000000 | 0.208239 |

The 5° limit is applied per 1/60 s. A single 30 Hz sample covers two such periods and steps 8.591°.

A temporary probe, not committed, also measured a synthetic 0.4 s stroke held to 0.8 s. Its open palm stepped 9.06° per 1/60 s in the rise with and without this change, and 6.49° before and 6.45° after in the recovery. `plan` makes no stroke quicker than 0.86 s, so the wrist test does not include it.

## Callers checked

`locomotion` calls `Gestures::converse` from `Gait::advance` and `Gestures::speaking` from `pose`; neither caller changed. `only_the_last_planned_stroke_comes_down_early` drives `Gestures` tick by tick at the 60 Hz step: earlier strokes give the poses of `sample`, the last differs only through its recovery, the line lasts `ceil(end / step)` ticks and a hand taken during the recovery still fades. The `speech` and `spoken` filters cover the speech tests in `locomotion` and `hand_pose`.

30 and 120 Hz are samples of the pure functions. The client steps gestures at 60 Hz only.

## Limitations

- No GPU run, no rendered motion and no person played or judged it. Whether a reader takes the early recovery as a turn cue is not tested.
- A last stroke with no hold needs about 1.25 s to qualify, because the finger recovery must start after the finger rise ends. Shorter closing phrases keep the old timing.
- The 120 ms lead is a design choice, not a measured value from Holler et al. (2017).
- Presentation only. No simulation, journal, replay or save code changed.
