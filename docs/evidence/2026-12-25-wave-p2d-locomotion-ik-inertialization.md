# Wave P2-D (Locomotion IK): Curb/Slope Foot-IK, Bollo Quintic Inertialization, 180-Degree Pivot & World-Space Foot Pinning (P85)

- Date: 2026-12-25 JST
- Tested commit: `b654a6514bd0c13eaae1e175c6e111b71581817a`
- Base: `origin/main` at `acd33f1cece91f6e0cc7289a260c585a3d8c2a61`
- Host: Windows x86_64, CPU-only test profile (`CARGO_BUILD_JOBS=4`, `--test-threads=4`, `--locked`)

## Summary of Changes

Strictly presentation-only locomotion and IK upgrades inside `elnath_client` (zero journal, replay, save, or simulation drift; zero heap allocations in steady-state stepping):

1. **Bollo (GDC 2018) Quintic Inertialization (`crates/elnath_client/src/locomotion.rs`):**
   - Added zero-allocation, pure-`Copy` `QuinticBlend`, `Inertializer`, `Vec3Inertializer`, and `QuatInertializer` evaluated in normalized time `u = t / T` as `(1 - u)^3 (c0 + c1 u + c2 u^2)` to satisfy exact C2 boundary conditions (`x(0) = x0, v(0) = v0, a(0) = a0; x(T) = 0, v(T) = 0, a(T) = 0`), clamped finite durations (`dt >= 0`, NaN/Inf sanitized), exact `0.0` / `Vec3::ZERO` / `Quat::IDENTITY` convergence at `t >= T`, and Bollo zero-overshoot clamping (`QuinticBlend::clamped`).
   - Hardened `QuinticBlend::clamped` against tiny offsets (`x0 = 1e-7, v0 = -1.0, a0 = 0.0, T = 0.1`) and minimum-duration saturation by bounding incoming approach velocity relative to `|x0| / t1` and enforcing `Q(1) * sign >= 0` against floating-point rounding.
2. **180-Degree Pivot Plant-and-Turn (`crates/elnath_client/src/locomotion.rs`):**
   - Added `PivotTurn` embedded in `Gait` and driven in `Gait::advance` / `pose`: detects single-tick or rapid multi-tick heading reversals (`>= 135 deg` while moving at `>= 0.4 m/s`) using a bounded, non-refreshing 32-entry fixed-size `100 ms` time-window ring buffer (preventing false triggers on continuous gradual turns), decays visual yaw offset via `QuinticBlend::clamped` over `PIVOT_DURATION_S = 0.115 s` (`<= 120 ms` visual lag, `0`-tick simulation delay) with subtle athletic crouch dip and inward bank, and permanently resets both active pivot state and accumulated yaw history on stop, dodge, airborne state, teleport, or non-finite inputs.
3. **Curb/Slope Foot-IK & World-Space Foot Pinning (`crates/elnath_client/src/ik.rs`, `crates/elnath_client/src/locomotion.rs`, `crates/elnath_client/src/gait_continuity.rs`):**
   - Added `foot_ground_target_ik` and two-pass shared-pelvis-drop `solve_feet_ground_ik` in `ik.rs` (removing the module-level dead-code suppression now that `locomotion.rs` calls `ik.rs` directly).
   - Added zero-allocation `FootPinState` on `Skeleton` locking planted stance feet in world space, preserving pins across duplicate presentation frames at high refresh rates (120/144 Hz rendering against 60 Hz `FixedUpdate`), advancing pin releases using elapsed presentation `dt` (`Option<Res<Time>>`, clamped finite `>= 0`), resolving pin/release transitions before computing Foot-IK weights so ankle position stays continuous across stance-to-swing liftoff, scaling the Foot-IK weight of a lifted foot by the release's own `1 -> 0` quintic so it reaches exactly `0` at expiry even when the swing has barely started, and clamping/resetting across jumps, dashes, excessive reach, or teleports (`> 1.0 m`).
   - Wired `solve_feet_ground_ik` and `FootPinState` into `locomotion::pose` while preserving Q1-B's inclusive `>= 0.08 m` airborne drop threshold, 16-triangle `Footprint` mesh, and `Paving` curb/crown sampling.
   - Replaced two pre-existing non-test `.unwrap()` calls in `Skeleton::gait_cycle` so `lint_hotpaths.py --strict` reports 0 findings.

## Measured Outcomes

- **Steady-state walking foot slide under world-space pinning** (`steady_walk_world_space_pinning_keeps_foot_slide_under_5mm_per_m`, 3.10 m walk at 1.55 m/s, physical contact derived independently from sole/shoe geometry + gait stance phase without querying `FootPinState`):
  - Aster flat: `0.20 mm/m` over 84 contacting foot ticks (116 stance pairs, `<= 5.0 mm/m` gate)
  - Yura flat: `0.36 mm/m` over 91 contacting foot ticks (116 stance pairs, `<= 5.0 mm/m` gate)
  - Yura 15-deg uphill: `1.03 mm/m` over 91 contacting foot ticks (116 stance pairs, `<= 5.0 mm/m` gate)
- **High-refresh pin persistence & presentation-`dt` release** (`high_refresh_render_frames_preserve_pins_and_advance_release_with_dt`): verified pins remain locked across duplicate 120 Hz and 144 Hz render frames against 60 Hz simulation and release duration scales with elapsed presentation `dt`.
- **Stance-to-swing liftoff continuity** (`stance_to_swing_liftoff_keeps_posed_ankle_continuous`): verified first swing frame enters active release with non-zero Foot-IK weight and actual posed ankle position stays continuous without single-frame pop/reversal.
- **Release expiry continuity** (`release_expiry_fades_foot_ik_and_the_posed_ankle_to_nothing`, both feet, flat and `+/-15 deg`, simulation held on the first swing frame, 144 Hz render frames): Foot-IK weight never rises, falls by less than `0.18` per frame, is `0.00001` on the last active frame and exactly `0` after it. The posed ankle moves `0.0000 mm` on the expiry frame and at most `20.61 mm` per frame out of `74.03-85.12 mm` total release travel (gate: under 25% of travel per frame). With the previous boolean weighting restored, the test fails: weight `0.987` to `0` at `0.0861 s`.
- **Per-foot walking slope contact** (`curb_45mm_and_15deg_slope_foot_ik_plants_cleanly_without_knee_lock`): each planted foot is checked alone against `+/-3 mm` shoe clearance. 13 checks per foot per slope over 24 phases, 2 of them double support, worst `0.0003 mm`. Mid-sole height stays a lower-foot check because a planted trailing foot rolls onto its toe.
- **Curb (`0.045 m`) & slope (`+/-15 deg`) Foot-IK:** verified within `<= 0.1 mm` in `ik::tests`, `<= 2.0 mm` curb sole error, `<= 3.0 mm` absolute standing/walking shoe contact clearance on `+/-15 deg` slopes through full `locomotion::pose` on Yura, with knee flexion bounded inside `[0.02, 2.6]` rad (`0` NaNs, `0` knee-lock pops).
- **Zero steady-state heap allocations:** verified `0` allocations via `crate::heap::allocs` directly on the warmed live `pose()` + `restore_clip()` ECS path (sloped terrain + paving curb + foot pinning + swing releases + 180-deg pivot reversal) as well as across `QuinticBlend`, `Inertializer`, `Vec3Inertializer`, `QuatInertializer`, `PivotTurn`, `FootPinState`, `Gait::advance`, and `ik::solve_feet_ground_ik`.

## Verification Commands

| Command | Result |
|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0, 0 warnings) |
| `cargo test --locked -p elnath_client --bin elnath_client -- locomotion:: gait_continuity:: ik:: --test-threads=4` | 89 passed, 0 failed, 0 ignored |
| `cargo test --locked -p elnath_client --bin elnath_client -- --skip locomotion:: --skip gait_continuity:: --skip ik:: --test-threads=4` (every other test; 707 passed in total) | 618 passed, 0 failed, 6 ignored |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_client/src/locomotion.rs crates/elnath_client/src/gait_continuity.rs` | pass (exit 0, 0 findings across 1 runtime file, 1 test-only file skipped) |
| `git diff --check origin/main..HEAD` | pass (run after Commit 2) |
| `python -I -B tools/audit_privacy.py` | pass (run after Commit 2) |

## Callers Checked

- `ik::solve_two_bone_ik`, `ik::foot_ground_ik`, `ik::foot_ground_target_ik`, `ik::solve_feet_ground_ik`: called by `locomotion::pose` and exercised by `ik::tests::{curb_45mm_and_slope_15deg_reach_target_without_nan_or_knee_lock, foot_ground_target_ik_reaches_pinned_xz_and_never_allocates, solving_never_allocates, ...}`.
- `locomotion::{QuinticBlend, Inertializer, Vec3Inertializer, QuatInertializer, PivotTurn, FootPinState, Gait::advance, pose}`: exercised by `locomotion::tests::{bollo_quintic_c0_c1_c2_continuity_and_exact_convergence, bollo_quintic_clamped_a0_has_zero_overshoot_and_zero_allocs, bollo_quintic_clamped_handles_tiny_offset_and_min_duration_saturation, pivot_180_detects_reversal_completes_within_120ms_and_handles_dt_spikes, pivot_180_does_not_false_trigger_on_gradual_turns, teleport_resets_pivot_turn_and_yaw_window_permanently, foot_pin_state_locks_releases_and_clamps_across_teleports_with_zero_allocs, descending_drop_airborne_threshold_is_inclusive_at_80mm, footprint_mesh_has_16_tris_and_valid_attributes, fitted_soles_and_shadows_meet_the_paving}`, `locomotion::gait_continuity::{steady_walk_world_space_pinning_keeps_foot_slide_under_5mm_per_m, high_refresh_render_frames_preserve_pins_and_advance_release_with_dt, stance_to_swing_liftoff_keeps_posed_ankle_continuous, release_expiry_fades_foot_ik_and_the_posed_ankle_to_nothing, curb_45mm_and_15deg_slope_foot_ik_plants_cleanly_without_knee_lock, steady_gait_ik_pinning_and_pivot_never_allocate, ...}`, and `live::tests::rapid_edits_during_speech_turns_and_landings_keep_the_rig_finite`.

## Limitations

- CPU-only verification: no Vulkan GPU capture, hidden smoke run, or human visual playtest was executed in this slice. Visual review of 180-degree pivot timing, curb stepping, slope ankle alignment, and pinned gait feel in motion remains open for the client rollup GPU QA run and human review.
- Shared documentation indexes (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were intentionally untouched per disjoint file ownership and remain deferred to the client rollup.
