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
