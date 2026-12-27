# Downhill knee continuity and stair contact during heel-off

- Date: 2026-12-27 JST
- Tested commit: `4b8d38f3ef78b62cdd2ca190de805f3f75372871`
- Review baseline: `0d5e45ecd94d9b2141ef78d3788ac97b607d47b4`
- Base: `origin/main` at `54fbdcf61431ab78553483f806964233d7c11c4b`
- Host: Windows 11 Home, Intel Core i7-11370H, unoptimized dev and test profiles, debug info off, two build jobs, one test thread

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client -- locomotion ik` | 130 (exit 0) | 0 | 0 ignored, 865 unit and 18 integration tests filtered out |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), zero findings | 0 | 0 |
| `git diff --check` | pass (exit 0) | 0 | 0 |
| `git diff --check origin/main...HEAD` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | stale map (exit 1) | refresh deferred to rollup |

The two substring filters selected 95 tests in `locomotion`, 19 in `ik` and 16 in other modules. The three integration targets ran zero matching tests (11 motion, 3 suite and 4 render cases filtered out). The unit tests took 410.31 s with `RUST_TEST_NOCAPTURE=1`.

## Callers checked

The unpinned portion of a leg needs swing clearance when the other foot lowers the pelvis. `locomotion::pose` calls `leg_turns`, which combines the planting correction with `ik::compensate_pelvis_drop`. It rotates the first knee correction into the adjusted hip frame and limits each combined turn to 90° from the animated pose.

### Review regressions

- `oblique_lift_crosses_the_forward_boundary_without_switching_sides` uses a hip at the origin, knee at (35.04883, −397.43415, 125.89721) mm, ankle at (60, −790, 250) mm and forward along +Z. Only the backward component of the transported pole reflects in the new bend plane. From 64 to 65 mm of lift, knee travel fell from 253.710 mm to 1.306147 mm. Ankle error measured 0.000054 mm at 64 mm and 0.000123 mm at 65 mm, down from 207.841 mm at 65 mm. The knee stayed on the same side and in the forward hemisphere.
- `partial_release_caps_both_turns_relative_to_the_animated_leg` runs both feet through the ground solver. The downhill foot induces a 350 mm shared drop while straight Aster retains its ankle target at weight 0.5. With 175 mm of clearance compensation, the hip turned 53.046867° and the knee turned 90° (previously 101.62058°).
- `partial_release_preserves_the_ankle_target_when_the_bend_plane_turns` reconstructs the ankle from both turns on a tilted leg and requires less than 0.1 mm of error. A temporary CPU comparison measured 0.000120 mm with the frame rotation and 12.836 mm without it.

### Downhill and stair checks

The CPU regression uses Aster's 356 mm thigh and 374 mm shin at forward angles of 0.42 and 0.35 radians. The table gives the knee's forward position relative to the lowered hip. The baseline used the original thigh pole and unbounded solve with the same inputs.

| Compensation (mm) | Before (mm) | After (mm) |
|---|---:|---:|
| 61 | +261.491 | +261.491 |
| 62 | +262.438 | +262.438 |
| 63 | +263.375 | +263.375 |
| 64 | +264.302 | +264.302 |
| 65 | +265.220 | +265.220 |
| 66 | −0.754 | +266.129 |
| 67 | −1.675 | +267.029 |

The original hip correction reached 180° at 66 mm. After the fix there were zero flips, less than 2 mm of knee travel per 1 mm increment and less than 0.1 mm of ankle target error. Peak hip and knee corrections were 24.533° and 43.610°. Separate tests cover an oblique plane and a straight leg at maximum drop where the knee reaches the 90° cap.

`stair_walk_keeps_one_tread_per_stance_through_heel_off` runs the CPU pose system with 160 mm risers, 630 mm treads and a 5 mm gap from the toe on ascent or heel on descent to the higher tread. Each direction covers six alternating stances of 24 samples each. Before the fix the foot stayed locked but jumped one tread high for the last three frames of every ascending stance. The corrected probes follow the unrolled footprint and evaluate its plane at the rolling ankle. Both directions recorded three plants per foot and no false plants. Across 288 stance samples the largest height errors were 0.000507 mm ascending and 0.000477 mm descending, within the tightened 0.1 mm tolerance.

## Performance and coding practices

A temporary unoptimized Rust harness compared the correction code at `0d5e45e` and the tested commit using the client's existing math library. Median time across five runs of 100,000 black-boxed calls rose from 1.586 to 1.610 µs per oblique solve (alternating 64 and 65 mm), and from 1.709 to 2.090 µs per partial release (including application to the thigh and shin, excluding the initial ground solve). These local CPU samples ran during a build and do not measure rendering. The allocation counters recorded zero heap allocations for the oblique solve and the composed tilted-leg correction.

The stair change uses the existing ground probes. No new dependencies, simulation state, journal writes or save changes. The filtered suite includes flat and sloped gait, curb, release and replay digest checks.

## Limitations

The four indexes were intentionally left unchanged for the combined rollup. Regenerate the architecture map and check it again there. No hidden GPU run or human playtest was performed. Visual review, GPU timing and independent blind review remain for rollup.
