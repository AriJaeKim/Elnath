# Articulated hands across 24 gaits (147-C)

- Date: 2026-12-26 JST
- Tested commit: 7b2a5c557413978e21c3fd5be00122aadb34ef47
- Base: origin/main at 3fc4fe9caf860a3084e08d0863effd6324f9ab01
- Host: Windows 11, Intel Core i7-11370H, CPU only, unoptimized dev and test profiles with debug info disabled, two Cargo jobs

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- gait_continuity:: hand_pose::` | 56 (41 gait, 15 hand), 380.92 s | 0 | 0 ignored, 902 filtered out |
| `cargo clippy --locked -j 2 -p elnath_client --bins --tests -- -D warnings` | pass (exit 0), one binary and three integration-test targets | 0 warnings or errors | 0 |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 findings | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 errors | 0 |
| `git diff --check` and `git diff --check origin/main HEAD` | both pass (exit 0) | 0 | 0 |

## Callers checked

- `articulated_fingers_follow_both_palms_across_24_gaits` pairs Aster and Yura proportions with walk, jog, run and sprint on grades 0, +0.25 and -0.25. All 24 cases use `Hands::bind` for both wrists and 30 finger joints. Each 60 Hz step calls `Gait::advance` (including `Layer::advance`), then `restore_clip`, `pose` and `Hands::blend_hands` before Bevy propagates transforms.
- After 120 warm-up ticks per case, one reference frame and 120 consecutive comparison ticks give 2,880 frame pairs and 86,400 finger comparisons. Local and world rotations are finite and normalized. Both palms turn more than 5° from reference in each case. Every finger link retains an absolute local quaternion dot product above 0.9999 and stays within 0.1° of its reference world orientation rotated by the palm delta.
- `follow_warns_on_five_world_fixed_bases_but_allows_a_pointing_index` counter-rotates bound joints and propagates them again. On each side the test-only `follow` detector flags five world-stationary bases and accepts one stationary extended index.
- `articulated_actions_reach_their_own_shapes_and_release_smoothly` exercises sprint fist, wave, offer, bundle carry, tool grip and tea separately through the hand layer. It checks the offer's grip and opening, per-side shapes, bounded steps and release to relaxed fingers and unposed wrists. The existing absent and partial bone tests still pass.
- The performance check found zero heap allocations across 240 warmed advancement, restore and pose steps with both articulated hands, pinning and a pivot. Runtime timing and GPU comparisons are N/A because all changes are test-only.
- The tests reuse the VRM role fixture, existing gait cases and pose systems. No dependency, simulation, save or replay changes. Clippy initially flagged fixed-size chunk iteration. The tested commit uses `as_chunks::<3>()`.

## Limitations

The CPU fixture uses the bundled body proportions and synthetic hand chains. Tea uses a controlled blend input at the hand overlay boundary. No live tea session, GPU capture or human playtest ran. The four documentation indexes and architecture map regeneration and check are deferred to rollup. Independent blind review is pending before rollup.

The shared host briefly reported 100% processor load during the initial build, above the 90% target. Builds used restricted processor affinity and below-normal priority. Subsequent total processor-time samples were below 90%, and sampled RAM remained below 85%.
