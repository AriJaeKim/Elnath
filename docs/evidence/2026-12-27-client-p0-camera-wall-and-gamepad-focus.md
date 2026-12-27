# Camera clearance at walls and gamepad focus

- Date: 2026-12-27 JST
- Tested commit: d1c2d1adb513b8e25272201f337f4e135c06ec67
- Base: origin/main at 54fbdcf61431ab78553483f806964233d7c11c4b
- Host: Windows 11 Home, Intel Core i7-11370H, CPU only, unoptimized dev and test profiles with debug symbols disabled

Cargo ran sequentially with two build jobs and one test thread. RAM and CPU were below the 85% and 90% limits at admission.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | — | — |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | — | — |
| `cargo test -p elnath_client -- framing input` | 71 | 0 | 0 ignored, 924 unit and 18 integration tests filtered out |
| `cargo test -p elnath_client -- gamepad_and_keyboard_submit_identical_intents a_controller_never_leaves_a_key_stuck stick_drift_inside_deadzone_leaves_replay_unchanged` | 3 | 0 | 0 ignored, 992 unit and 18 integration tests filtered out |
| `cargo test -p elnath_client -- gameplay_orbit_at_wall_corners photo_entry_teleport_and_recovery gameplay_boom_sweep --nocapture` | 3 | 0 | 0 ignored, 992 unit and 18 integration tests filtered out |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | — | — |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 898 crates and 60 assets | — | — |
| `git diff --check` and `git diff --check origin/main HEAD` | both pass (exit 0) | — | — |
| `python -I -B tools/generate_architecture_map.py --check` | — | stale (exit 1) | Index refresh deferred to rollup |

The framing and input filter selected 33 framing tests, 11 input tests and 27 other matches. The three live tests additionally cover controller and keyboard intent parity, held keys and stick drift. The measurement command prints results from three tests already counted in the 71.

## Camera measurements

The baseline is `6a5f998fa1edb32e42a18db0787ab99e34dad1cb` with the new tests added. The measurement command above reproduced both review findings (1 passed, 2 failed, 0 ignored, 992 unit tests filtered out). The orbit exceeded the motion bound and the photo camera returned identity on entry. The tables compare that baseline with the tested commit.

`gameplay_orbit_at_wall_corners_stays_smooth_across_chase_zoom` drives `Chase` through `follow` and `Director::gameplay_reach` at the held-arrow rate from `live::sample` (1.8 rad/s). The pivot is 0.46 m from a 2 m wall, 0.01 m beyond its padding. Each sweep starts in open space, crosses parallel, turns toward the wall and reverses, on both sides. Each frame checks the full sight line against the 0.15 m skin. The largest 3D step must stay below 1.8 times the free orbit arc length per frame at that zoom.

### Worst 3D eye displacement in metres per frame, before → after

| Zoom | 30 Hz | 60 Hz | 144 Hz |
|---|---:|---:|---:|
| 3 m | 1.2262194 → 0.2732086 | 0.7937654 → 0.1373800 | 0.3395524 → 0.0573724 |
| 4 m | 2.0715494 → 0.3678022 | 1.0500766 → 0.1862634 | 0.4784696 → 0.0776946 |
| 5 m | 2.7394605 → 0.4552302 | 1.4255149 → 0.2285354 | 0.5949922 → 0.0960602 |
| 6 m | 3.2971156 → 0.5432075 | 1.7047361 → 0.2725840 | 0.7246189 → 0.1139204 |
| 7 m | 3.8560545 → 0.6240512 | 1.9839776 → 0.3149745 | 0.8432536 → 0.1317952 |
| 8 m | 4.4157910 → 0.7355543 | 2.2632322 → 0.3735918 | 0.9936644 → 0.1621699 |
| 9 m | 5.0219622 → 0.8189507 | 2.5904229 → 0.4119996 | 1.1540895 → 0.1761807 |
| 10 m | 5.6113000 → 0.9023380 | 2.9093101 → 0.4537959 | 1.2866426 → 0.1922550 |
| 11 m | 6.1964421 → 0.9921774 | 3.2301900 → 0.4970558 | 1.4139224 → 0.2113936 |
| 12 m | 6.7823777 → 1.0752640 | 3.5525208 → 0.5401736 | 1.5412031 → 0.2251251 |
| 13 m | 7.3689184 → 1.1581368 | 3.8718665 → 0.5816669 | 1.6684855 → 0.2426762 |

### Worst horizontal displacement in metres per frame, before → after

These XZ measurements match the review's metric. The 3D measurements above also include the change in camera height. The largest absolute steps occurred at 13 m at all three rates.

| Rate | Default 4 m | Maximum 13 m |
|---|---:|---:|
| 30 Hz | 2.0231047 → 0.3560026 | 6.8040023 → 1.0888759 |
| 60 Hz | 1.0431362 → 0.1805977 | 3.4730957 → 0.5490274 |
| 144 Hz | 0.4541826 → 0.0753423 | 1.5037851 → 0.2293336 |

## Callers checked

- `boom` anticipates a corner before the camera turns parallel to a nearby wall. A parallel view can now sit closer to the player. The long-wall sweep checks monotonic release back to full reach when facing parallel or away. The parallel approach from 1,100 mm down to 10 mm checks 1 mm steps below 0.05 m and damped return below 0.08 m per frame at 60 Hz. A separate chase test checks all four near-plane corners at a 10 mm gap and restoration of the original lens. A sudden obstruction still clamps immediately, including at zero elapsed time.
- `photo_entry_teleport_and_recovery_keep_yaw_at_zero_reach` enters with F10 at a 10 mm gap, recovers to 2.6 m in clear space, teleports back to zero reach and recovers again. Every frame preserves the 0.35 rad entry yaw at default pitch and offsets. Editor, photo and replay checks passed.
- Bevy `InputPlugin` → `lift_pad` → `read_pad` previously emitted a fresh F press in the background and kept F down after focus loss. Raw controller events now leave movement, hotbar, menu keys and prompt selection idle in the background. Losing focus releases two buttons sharing F exactly once, clears the trigger bank and zeros the stick. Refocusing resumes live axes without replaying the background button presses. A new focused press works.

## Performance and coding practices

The 4,096-query boom sweep measured zero heap allocations before and after. Single unoptimized CPU samples took 11.0616 ms before and 18.2785 ms after, excluding lens adjustment and rendering. These timings do not establish a performance trend.

The camera uses Bevy ray casts and the existing critically damped spring. The segment calculation now considers the minimum of the angular reach along each wall face as well as the endpoints and corners. The hard stop remains independent of the spring. Window focus uses the same release path as controller removal. No new dependency, simulation authority, save format or journal change.

## Earlier checks on this slice

Before the orbit review, `cargo test -p elnath_client -- orbiting_a_close_corner backing_into_the_near_plane unfocused_primary_window losing_window_focus gameplay_boom_sweep --nocapture` reproduced four failures on the original branch base with the initial regression tests (1 passed, 4 failed, 987 unit tests filtered out). After the initial changes all five passed, with 987 unit and 18 integration tests filtered out. Those runs predate the gameplay-speed sweep.

## Limitations

No hidden GPU run, physical controller session or human playtest was performed. GPU timing and visual review, hardware playtesting, the four index updates and independent blind review are deferred to rollup. The motion bounds above apply to the stated sweeps. A new obstruction takes priority over any frame travel bound.
