# Locomotion, combat and foot contact — 2026-12-26 JST

Code and tests at `7113c3e22002f289ee675b56ea8bf7a20f596397` on base `be88d90c11d812576fbecb6cf4a1f5418fc76b0a`.

## Coverage

- Solo sampling reads the player's fighter action. Connected sampling reads the owner's fighter view once per new pose tick. Tests drive a real light strike through `UseSkill` and a guard through a constructed snapshot. Duplicate packets keep the same pose and other avatars do not inherit the owner's action.
- Windup, strike, early recovery, guard, stagger and guard break blend over the gait. The practice dummy retains its own clock. The base rejects `UseTechnique` and exposes no technique identifier in `FighterView`. The pose consumes the same fighter phases for techniques. End-to-end technique activation awaits the Skill Forge rollup.
- Pivot tests measure actor yaw plus the visual offset across signed quarter turns, half turns, reversals and the wrap seam. The speed bound is the peak of a 115 ms rest-to-rest quintic over 180 degrees.
- Both reach breaks and liftoff finish an 80 ms release before the foot can lock again. Aster and Yura are checked over a 160 mm riser at three edge positions per rig, including contact within 2 mm of the fitted toe.
- Both carry presets hold −12° of wrist flexion during contact. The test checks mirrored wrist rotations and bounds across all 264 sampled frames.

## CPU verification

The client has a binary target only. Cargo rejected the requested library target and multiple positional filters. Used `RUSTC_WRAPPER=""`, `CARGO_BUILD_JOBS=2` and `_LINK_="/DEBUG:NONE /INCREMENTAL:NO /OPT:REF"` for the Windows test link. The first link was stopped after host memory reached 97.8%. A later run stopped at 86%. A concurrent relink failed because the test executable was in use. The completed checks below used the same compiled test binary with the suites run sequentially.

- Cargo built the test executable with `cargo test -j 2 -p elnath_client --bin elnath_client -- locomotion:: ajian_ hand_pose:: --test-threads=4`. After the interrupted run, both suites ran directly from the client package directory. The verified executable had SHA-256 `36ccf350fb2efe5857a3acfa964acc7854166756e7e6898bec94818c2e99b12f`.
- Test harness filters `locomotion:: ajian_ hand_pose:: --test-threads=6` — 91 passed, 0 failed, 1 ignored (`ajian_gestures::tests::profile_sampling`, release timing only), 795 filtered out.
- Test harness filters `ik:: practice:: secondary::tests::curb_step locomotion_and_secondary_motion_leave_jump_and_walk_digest_unchanged a_coordinated_run_leaves_the_digest_unchanged tea_break_poses_clinks_and_leaves_replay_unchanged --test-threads=2` — 36 passed, 0 failed, 0 ignored, 851 filtered out.
- `cargo clippy -j 2 -p elnath_client --bin elnath_client --tests -- -D warnings` passed with 0 warnings.
- `cargo fmt --all -- --check` passed with 0 differences.
- `python -I -B tools/audit_privacy.py` reported 0 findings. `git diff --check` and the staged diff check reported 0 errors.

CPU-only verification. No GPU capture, human playtest or live multiplayer session. Architecture map regeneration and check, feature catalog, systems list and backlog updates are deferred to the combined rollup.

## Review Fix Verification

Code and tests at `6656260b8d1748774b666de77d8da00f04e12464`. The client has only a binary target. Cargo rejected the library target and multiple positional filters, so the combined run passes its filters to the test harness after `--`. Both debug profiles disabled debug information, the compiler wrapper was empty and Cargo used two jobs.

| CPU check | Passed | Failed | Ignored | Filtered out |
| --- | ---: | ---: | ---: | ---: |
| `cargo test -j 2 -p elnath_client --bin elnath_client -- locomotion:: ajian_ hand_pose:: secondary:: --test-threads=4` | 252 | 0 | 3 | 638 |
| `cargo test -j 2 -p elnath_client --bin elnath_client gait_continuity -- --test-threads=4` | 37 | 0 | 0 | 856 |
| `cargo test -j 2 -p elnath_client --bin elnath_client -- ik:: steep_grades_and_a_crease --nocapture --test-threads=2` | 16 | 0 | 0 | 877 |

The combined run includes all 37 gait tests. The last run repeats the terrain matrix alongside 15 IK tests. The three ignored release measurements are `profile_sampling`, `spring_cost` and `cloth_cost`. Test executable SHA-256 was `771f630a3a0d53468983f496a36045192a82fcd47300fea37561e41201b4bc8c`.

- Walk and run on Aster and Yura covered grades ±0.45 and ±0.50 and a flat-to-0.30 crease. Across 20 cases of 121 ticks, peak pitch error after removing foot roll was 2.87° or less, penetration stayed below 0.85 mm and terrain-relative ankle rise or fall stayed below 27.72 mm per tick. Both rigs also walked over a 160 mm riser with less than 90 mm of vertical ankle travel per tick.
- The signed 180° reversal followed by three steady ticks and 10° of steering stayed within the quintic speed bound. Signed 44°, 45° and 46° turns all eased to completion.
- Backward travel kept the held guard facing forward. For gaps of 6 and 12 ticks, guard entry and release matched the previous action through the missing ticks and one update of the new action on arrival. Duplicate frames held the same pose.

`cargo clippy -j 2 -p elnath_client --bin elnath_client --tests -- -D warnings` reported 0 warnings. `cargo fmt --all -- --check` reported 0 differences. `python -I -B tools/audit_privacy.py` reported 0 findings and `git diff --check` reported 0 errors. The tracked architecture map remains stale pending the combined rollup. A separately generated map passed its check. No GPU, live network or human playtest was run.
