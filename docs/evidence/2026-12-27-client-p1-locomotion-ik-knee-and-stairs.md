# Downhill knee continuity and stair contact during heel-off

- Date: 2026-12-27 JST
- Tested commit: `f6bddd81ff3e02bafb1b9a3d7e25d5d2352b52fc`
- Base: `origin/main` at `54fbdcf61431ab78553483f806964233d7c11c4b`
- Host: Windows 11 Home, Intel Core i7-11370H, unoptimized dev and test profiles, debug info off, two build jobs, one test thread

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client -- locomotion ik` | 127 (exit 0) | 0 | 0 ignored, 865 unit and 18 integration tests filtered out |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), zero findings | 0 | 0 |
| `git diff --check` | pass (exit 0) | 0 | 0 |
| `git diff --check origin/main...HEAD` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | stale map (exit 1) | refresh deferred to rollup |

The two substring filters selected 93 tests in `locomotion`, 18 in `ik` and 16 in other modules. The three integration targets ran zero matching tests (11 motion, 3 suite and 4 render cases filtered out).

## Callers checked

`locomotion::pose` calls `ik::compensate_pelvis_drop` for the unpinned share of a leg when the other foot lowers the pelvis. The correction carries the previous bend direction onto the new hip-to-ankle axis and keeps it facing forward. It and `foot_ground_target_ik` share the same 90° limit for each hip and knee correction.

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

`stair_walk_keeps_one_tread_per_stance_through_heel_off` runs the CPU pose system with 160 mm risers, 630 mm treads and a 5 mm gap from the toe on ascent or heel on descent to the higher tread. Each direction covers six alternating stances of 24 samples each. Before the fix the foot stayed locked but jumped one tread high for the last three frames of every ascending stance. The corrected probes follow the unrolled footprint and evaluate its plane at the rolling ankle. Both directions recorded three plants per foot and no false plants. The lower of heel and toe stayed within 0.001 mm of the expected tread across all 288 stance samples (2 mm test tolerance).

## Performance and coding practices

A temporary unoptimized CPU timing loop cycled through lifts of 61–67 mm with 100,000 black-boxed solves. It took 76.3782 ms before and 118.3212 ms after, about 0.42 µs extra per active correction. This measures the correction alone, excludes rendering and is a single local timing sample. The compensation allocation counter recorded zero heap allocations. The stair change uses the existing ground probes. No new dependencies, simulation state, journal writes or save changes. The filtered suite includes flat and sloped gait, curb, release and replay digest checks.

## Limitations

The four indexes were intentionally left unchanged for the combined rollup. Regenerate the architecture map and check it again there. No hidden GPU run or human playtest was performed. Visual review, GPU timing and independent blind review remain for rollup.
