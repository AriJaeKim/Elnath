# Tea arm two-bone IK · 149-C · 2026-12-26 JST

Code and tests at `2952ca5ed0b6d6618316b6953639e6afd589d181`, based on
`8a398853f44309799afb9c59da61819e1006fef1`.

`locomotion::pose` → `Skeleton::tea_arms` → `tea::Arm::hold` → `ik::solve_two_bone_ik`.
The client converts the model-space elbow turn into the shoulder frame and
retains the saucer palm twist. The tea input handler, prop placement,
simulation, journal and replay code are unchanged.

## CPU checks

| Command | Result |
| --- | --- |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- tea:: ik::` | 24 passed (9 tea, 15 IK), 0 failed, 0 ignored, 866 filtered out |
| `cargo clippy --locked -j 2 -p elnath_client --bins --tests -- -D warnings` | Passed with 0 warnings or errors |
| `cargo fmt --all -- --check` | 0 formatting differences |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `git diff --check` | 0 whitespace errors |

Both hands at 0.6×, 1.0× and 1.4× passed 51 lift samples each. All 306
reconstructed wrists were within 0.000001 m of the original targets. The
projected elbow and pole directions had a dot product above 0.99999.
Far targets stopped at 98% reach. Pole-aligned targets produced finite
poses. Zero-length, non-finite and severely disproportionate arms kept
the clip. The test allocator counted 0 allocations over 202 holds.

CPU only. No GPU capture, human playtest or replay run. The architecture
map check reported stale entries after the source change. The rollup owns
regeneration and refresh of all four indexes. General prop and bench reach
remain outside this slice.

## Review Fix Verification

Code and tests at `b6b515c64c2813a95fd92d2c528c81a13b89fa54`.
The tea pose now follows the solved elbow and wrist positions with shortest
arcs. The shared solver and its leg hinge threshold are unchanged.

The `traveler` and `yura` bind fixtures each passed 306 wrist targets
(both arms, 51 lift samples, 0.6×, 1.0× and 1.4×). All errors were below
0.000001 m. With the 1 mm wrist rise in the unscaled `yura` fixture, left
palm normal Y went from −0.77166015 before the fix to +0.872044 after it.
At 0.6× and 1.4× it measured +0.8720441. Across all 306 `yura` samples,
each composed joint rotation stayed within 2° of the straight arm and
the cup and saucer grip positions stayed within 1 mm of that reference.

| Command | Result |
| --- | --- |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- tea:: ik::` | 25 passed (10 tea, 15 IK), 0 failed, 0 ignored, 866 filtered out |
| `cargo clippy --locked -j 2 -p elnath_client --bins --tests -- -D warnings` | 0 warnings, 0 errors |
| `cargo fmt --all -- --check` | 0 formatting differences |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `git diff --check` | 0 whitespace errors |

CPU only. The checked-in architecture map still needs the rollup refresh.

## Warmed hold timing on the rollup

Against `a3c699892059f8d1a618b045c48b0a0029797896`, the median time for one
two-hand hold at `2c9d5369a28e10ee1c8fa995c0a988ecad622897` rose from
1.087424 to 3.023396 µs on Yura and from 1.066357 to 2.584880 µs on Aster.
Both implementations ran in the same unoptimized test binary. See the
[paired batches and method](2026-12-27-rollup-152-client-props-ik-masonry-cloth.md#warmed-tea-holds).
The regenerated architecture map passed its check on the rollup.
