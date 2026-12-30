# Residents gesture with their hands while saying a line

- Date: 2026-12-31 JST
- Tested commit: 0c74efcc2ca3b79a8867e49102f7de1a54eb001c (rebased cleanly onto main `785a005cb96dbf3f480d2be01d690341e6af31eb` as `db408c7ef1af3976f2b78ca8ab06a9a0fc71d04c` with identical Rust diff; only `docs/ARCHITECTURE_MAP.md` regenerated)
- Base: main at 785a005cb96dbf3f480d2be01d690341e6af31eb (originally tested on 9d109542d35b7c623bd219100b8b88a558d74828)
- Host: Windows 11 desktop, CPU only
- Cargo: `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass | 0 | 0 |
| `cargo clippy -p elnath_client --tests -- -D warnings` | pass | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client -- --test-threads=2` | 1464 | 0 | 9 ignored |
| `python -I -B tools/generate_architecture_map.py --check` | pass | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | 0 | 0 |

`elnath_client` has no library target, so `--bin elnath_client` replaces
`--lib`.

Filtered runs of the same code, all with `--bin elnath_client`:
`conversational_hands` 9 passed, `gesture_track` 16 passed, `hand_pose` 24
passed, `gait_continuity` 42 passed.

## Callers checked

- `dialogue::Conversation::present_reply` writes the `Reply` that
  `locomotion::react` reads. Only the addressed resident calls `Gestures::talk`.
- `Gait::advance` calls `Layer::free_hands` and `Gestures::converse` once per
  60 Hz pose tick, after the full-body takes.
- `locomotion::pose` calls `Gestures::speaking`, blends the arms and then
  `Hands::blend_speech`, after `Hands::blend_hands`.
- `a_spoken_line_moves_the_speakers_hand_and_releases_it` runs `react`,
  `Gait::advance` and `pose` on the CPU rig with Yura's proportions.
- The simulation, journal, saves, replay and network messages are unchanged.

## Limitations

- No GPU or Vulkan run. Nobody has reviewed the motion by eye.
- A happy reply makes the resident bow with both arms, so only the part of the
  line that outlasts the bow is gestured.
- Point, extent, handle and landmark shapes are tested but no line chooses them.
- Lines under 0.86 s get no gesture. The player's avatar says no lines.
- Upstream's referent memory and scored choice of hand are not ported.
