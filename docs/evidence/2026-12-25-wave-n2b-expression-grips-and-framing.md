# Wave N2-B: Oculomotor AU6, Napier Grips, and Optical K-Studio Framing

- Date: 2026-12-25 JST
- Tested commit: `e07a74f723f21eb6f51b55d24f3628dfd80dcb2e`
- Base: `origin/main` at `0b47ded6254dae62207f23942388bd08c488e44c`
- Host: primary Windows 11 desktop, CPU only, debug build (`RUSTC_WRAPPER=""`, `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

## Summary of Changes

1. **Oculomotor Gaze–Lid Coupling & FACS AU6 Eye-Smile (`crates/elnath_client/src/expression.rs`):**
   - Coupled normalized downward eye pitch (`0.24x`, eased with `GAZE_LID_EASE_S = 0.06 s`) into bilateral upper-eyelid follow (`blinkLeft`/`blinkRight`) with work-focus downward gaze during `Gather`/`Craft` and `LookAt::Target` head-space gaze resolution.
   - Applied surprise suppression (`open_eye = (1. - face.emotions[SURPRISED]).clamp(0., 1.)`) to downward gaze lid-follow so `surprised = 1.0` keeps both upper lids wide open even when `overrideBlink` is unrestricted.
   - Added deterministic LCG saccadic blink triggers on rapid `> 22°` gaze jumps with refractory cooldown (`SACCADE_BLINK_COOLDOWN_S = 0.65 s`) so rapid jumps never strobe.
   - Added bounded bilateral FACS `AU6` cheek-raise (`AU6_CHEEK_MAX = 0.22`) and eye-smile lid narrowing (`AU6_LID_MAX = 0.14`, ceiling `MAX_PASSIVE_LID = 0.35`) in `Face::arbitrate_with_au6`, yielded to active blinks, `surprised`, and authored `overrideBlink` rules so eyes never over-close.
2. **Napier Power-vs-Precision Grip Dispatch & Wrist Dorsiflexion (`crates/elnath_client/src/hand_pose.rs`):**
   - Fixed `Preset::Grip` wrist angle to physiological `-12°` dorsiflexion (`POWER_GRIP_WRIST_DEG`) and preserved `-12°` dorsiflexion across heavy-tool crafting targets while keeping the Handcraft `PICKUP_GRIP` reach curve for `Task::Gather`.
   - Added `Preset::Precision` (pad-to-pad thumb-index pinch with `-6°` dorsiflexion and relaxed ulnar pinky cascade) and `grip_for_item` dispatching `HerbalTonic`, `WayfarerRation`, and `Pot` to `Preset::Precision` while keeping `Blade`, `Reed`, `Clay`, and `Ore` on `Preset::Grip`.
3. **Optical Portrait Focal-Length Compression & 3-Ray Whisker Occlusion (`crates/elnath_client/src/framing.rs`):**
   - Added optical portrait vertical FOV targets to K-studio views (`Full`/`Back`: `38°`, `Bust`: `25°`, `Face`: `17°`) with distance-compensated reach `r' = r_0 * tan(55°/2) / tan(FOV_1/2)`, tight-wall FOV widening fallback capped at `CHASE_FOV_DEG = 55°`, and exact `55°` restoration when K closes (chase camera FOV remains untouched at `55°`).
   - Upgraded `boom()` to a 3-ray whisker fan (`±0.28 m` lateral feelers) and added `BoomSpring` asymmetric occlusion hysteresis: inward occlusion clamps rendered reach immediately to `<= raw_reach` and synchronizes spring state with zero outward velocity across zero, normal, and large `dt` spikes so the camera never renders inside a wall, while outward recovery glides smoothly with critically-damped `BOOM_PULL_OUT_TAU_S = 0.35 s`.

## Commands

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0, 0 warnings) | 0 | 0 |
| `cargo test --locked -p elnath_client -- --test-threads=4` | 632 (630 bin + 2 `motion_qa`) | 0 | 21 (6 bin: opt-in profiles/audio/crowd; 8 `motion_qa`, 3 `qa_suite`, 4 `render_qa`: hidden Vulkan GPU) |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, 0 findings) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

### New Deterministic CPU Unit Tests (10)

- `expression::tests::downward_gaze_couples_into_bilateral_upper_eyelid_follow`
- `expression::tests::saccadic_blink_triggers_deterministically_above_22_deg_with_cooldown`
- `expression::tests::happy_arbitration_blends_bounded_bilateral_au6_without_overclosing_eyes`
- `expression::tests::surprised_suppresses_downward_gaze_eyelid_follow`
- `locomotion::hand_pose::tests::power_grip_uses_physiological_dorsiflexion`
- `locomotion::hand_pose::tests::napier_precision_dispatch_and_ulnar_cascade`
- `framing::tests::optical_portrait_fov_targets_distance_compensation_and_tight_wall_fallback`
- `framing::tests::boom_three_ray_whiskers_detect_lateral_wall_corners`
- `framing::tests::boom_spring_clamps_inward_immediately_and_recovers_outward_without_overshoot`
- `framing::tests::sudden_wall_occlusion_never_renders_inside_wall_across_dt_spikes`

## Callers checked

- `expression::animate` (`crates/elnath_client/src/expression.rs`, registered by `live::RegionPlugin`) — exercised by `expression::tests::the_active_camera_lowers_the_far_lid_of_a_bound_rig`, `expression::tests::a_rig_without_the_shapes_gets_none_and_a_moving_camera_allocates_nothing` (0 heap allocations), `expression::tests::surprised_suppresses_downward_gaze_eyelid_follow`, and `live::tests::arbitrated_faces_and_bounded_gaze_leave_replay_unchanged` (replay digest parity).
- `locomotion::Gait::advance` / `locomotion::pose` (`crates/elnath_client/src/locomotion.rs`) calling `hand_pose::Layer` and `hand_pose::Hands` — exercised by all 13 `locomotion::hand_pose::tests::*` (including 0-alloc `hands_never_allocate` and 3D glove raycast `thumbs_clear_every_finger_of_each_bundled_glove` on both bundled VRMs) and `live::tests::hand_presets_restore_the_clip_and_leave_replay_unchanged`.
- `main::follow` (`crates/elnath_client/src/main.rs`) calling `framing::boom` and `framing::Director::frame` — exercised by all 14 `framing::tests::*` (including sudden-occlusion zero/variable/spike `dt` wall clamp, K open/close camera & FOV restoration, height scaling, house clearance, and `views_never_reach_the_journal_while_walking` replay parity).

## Performance & Good Coding Practices

- **Hot-path allocations:** Zero per-frame heap allocations verified in `a_rig_without_the_shapes_gets_none_and_a_moving_camera_allocates_nothing` (0 allocs over 720 frames) and `hands_never_allocate` (0 allocs over 300 ticks); `boom()` and `BoomSpring::step()` operate purely on stack scalars/vectors.
- **Simulation authority:** All three modules remain strictly presentation-only; replay parity verified in `arbitrated_faces_and_bounded_gaze_leave_replay_unchanged`, `hand_presets_restore_the_clip_and_leave_replay_unchanged`, and `views_never_reach_the_journal_while_walking`.
- **Frame time delta:** GPU 1080p p50/p95 ms was not measured on this slice (`unknown`).

## Limitations

- Hidden Vulkan GPU suites (`qa_suite`, `render_qa`, `motion_qa` ignored tests) and the live audio output test were not run in this CPU-only slice pass; they run during wave rollup verification.
- Headless crates (`elnath_core`, `elnath_worldgen`, `elnath_sim`, `elnath_net`) and shared project indexes (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were not modified per disjoint slice ownership and will be refreshed by the rollup integrator.
- No human visual playtest of Yura's downward-gaze lid follow, AU6 eye-smile, Napier precision pinch, or K-studio optical portrait lenses was performed.
