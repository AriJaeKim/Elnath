# GPU QA suite replay and motion QA hip jump

- Date: 2026-12-28 JST
- Tested commit: 85e9bb974a07b2f4f2799b4db588fc0f25366ff5
- Earlier tested commit: eae44cfba2c3c3f9ab8033f2c8e55e50b30ef08a, for the rows under "Earlier commit"
- Base: main at a7e646a05db14d494c5d527f3cd365b2b4588ff3
- Host: Windows 11 Pro 26300, Ryzen 7 7800X3D, 31.1 GiB RAM, RTX 2080 Ti (driver 621.40, Vulkan). Debug builds. All GPU runs were hidden.

## Commands

Every cargo command ran with `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, `RUSTC_WRAPPER` empty, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`.

### Tested commit 85e9bb97

It changes only `motion_qa.rs`, `motion_qa/continuity.rs`, `motion_qa/session_tests.rs` and the architecture map.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client motion_qa:: -- --test-threads=1` | 26 | 0 | 1151 filtered, not rerun on this commit |
| `cargo test --locked -p elnath_client --test motion_qa -- --test-threads=1` | 3 | 0 | 8 ignored, run in the next row |
| `cargo test --locked -p elnath_client --test motion_qa -- --ignored --nocapture --test-threads=1` | 8 | 0 | 3 filtered, run in the row above |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `git diff --check a7e646a05db14d494c5d527f3cd365b2b4588ff3..HEAD` | pass, exit 0 | 0 | 0 |

`qa_suite` was not rerun. `qa_suite.rs` is unchanged since eae44cfb, where it passed 3 of 3.

### Earlier commit eae44cfb

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --lib -- --test-threads=1` | none | fail: `no library targets found` | The package has only a binary target. The next two rows run its unit tests. |
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=1 locomotion:: live::` | 252 | 0 | 1 ignored, 922 in the next row |
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=1 --skip locomotion:: --skip live::` | 914 | 0 | 8 ignored, 253 in the row above |
| `cargo test --locked -p elnath_client --test qa_suite -- --ignored --nocapture --test-threads=1` | 3 | 0 | 0 |
| `cargo test --locked -p elnath_client --test motion_qa -- --ignored --nocapture --test-threads=1` | 8 | 0 | 3 filtered, run in the next row |
| `cargo test --locked -p elnath_client --test motion_qa -- --test-threads=1` | 3 | 0 | 8 ignored, run in the row above |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, 60 assets and 898 crates | 0 | 0 |
| `git diff --check a7e646a05db14d494c5d527f3cd365b2b4588ff3..HEAD` | pass, exit 0 | 0 | 0 |

The unit tests ran in two parts at the same time. An earlier single run was stopped by a 30-minute tool limit after 832 of 1175 tests had started, with no failure. It is not counted above. The 9 ignored unit tests are release timing profiles or need a GPU or an audio output.

## Root causes

### QA suite

The client loads the living 3x3 atlas. The test replayed one region with `Simulation::new`, so its digest could not match (`61968e1a…` from the client, `6f473314…` from the test). The test now replays `elnath_net::load_atlas(None, 42, 1)`. The tick, digest and clock checks remain, and it also compares the whole atlas digest.

### Hips at frame 150

This was an error in the measurement. The simulation turns the actor by 180 degrees in one tick. In the same tick `PivotTurn` turns the hips back by as much and then eases them round over 115 ms. The report read only the hips' local rotation, so it saw the 180 degrees and not what cancelled them.

The report now splits the visible heading (actor yaw plus pivot offset) off the hips and checks it as its own `heading` track. The hips stay in the session track.

The pivot offset is in the model frame, and the hips' rotation is local to their parent. The split moves the offset into the parent's bind frame first, read from the rest transforms that the rig binds to. Without that, a parent turned by 90 degrees about X shows a false hip jump of over 180 rad/s in a turn that is cancelled.

The split also checks the raw actor, offset, parent and hip rotations before it normalizes any of them. A malformed one, such as (0, 0, 0, 2), fails the run and stays in the reported pose.

**The session, idle, walk and run limits are unchanged. The heading has a new limit of 23 rad/s, above the 12 rad/s of the body.** A half turn on the 115 ms quintic peaks at 22.9 by calculation, and no curve inside the documented 120 ms budget stays under 14. An actor turn without the pivot measures over 180 and fails. To hold the heading to 12 the pivot would have to be longer, which is a design decision.

### Legs at frames 152 and 321

These were real pops, in `locomotion.rs`:

- A planted foot stayed pinned in the world while the body turned over it, which wound the leg around the hip. Its release offset was kept in the frame of the actor, which snaps. Pins now let go during a pivot, and the offset follows the visible heading.
- The stride sampled the ground under the actor's heading, not the visible one. On a slope a swinging foot took the height of the wrong spot, 12 cm off in the new test.

### Trunk at frame 324

The hip reading had hidden a third pop. `Gait::bank` took the whole reversal in one tick, which moved the Aster spine by 17.2 rad/s. The bank now eases to the same goal.

### Peak change per frame, scripted session

| Rig and run | Body, limit 12 | Legs, limit 20 | Heading, limit 23 |
|---|---|---|---|
| Aster, stock and XPBD, GPU | 7.0 | 15.7 | 20.2 |
| Yura, stock and XPBD, GPU | 7.0 | 15.3 | 20.2 |
| Aster, CPU | 10.3 | 15.6 | 20.2 |
| Yura, CPU | 10.3 | 15.4 | 20.2 |

Before the fix the CPU rigs reached 41.0 (Aster) and 29.5 (Yura) in the legs.

## New tests

Each of these fails when its fix is taken out:

- `a_turning_body_carries_its_feet_and_plants_them_after`
- `a_turning_body_steps_on_the_ground_it_faces`
- `a_reversal_banks_the_trunk_without_a_pop`
- `scripted_turns_stay_inside_the_session_limits_on_both_player_rigs` plays the QA script through the live client's systems on the CPU. It fails without the pin and bank fixes, but not without the ground fix.

Two more cover the heading split:

- `a_rotated_hip_parent_shows_the_same_turn` plays the script on a rig bound like an import, with a hip parent turned by 90 degrees about X. Its hip peak matches the upright rig within 0.1 rad/s, and the old calculation still reads over 180.
- `a_malformed_raw_rotation_is_rejected_before_the_split` covers (0, 0, 0, 2), zero, infinite and NaN rotations in each of the four inputs.

`heading_limit_admits_the_fastest_documented_pivot_and_little_more` ties the new limit to the pivot length.

## Callers checked

- `FootPinState::resolve_foot` and `face`: `locomotion::pose` for every rig. Covered by the unit tests, including the pin, stair, slope and allocation tests, and by the GPU motion runs.
- `Gait::advance`: the live client's gait update. Covered by the CPU session and the gait tests.
- `split_heading`, `rest_parent` and `Skeleton::heading`: `motion_qa::record` and the CPU session.
- `elnath_net::load_atlas`: `qa_suite.rs`, called with the same seed and revision as the client.

No simulation, protocol or save code changed. The new state is presentation only.

## Limitations

- During a turn, about 7 ticks, the feet step round with the body and are not pinned to the ground. They pin again when the pivot ends.
- The trunk reaches its lean over about 125 ms where it used to jump there.
- No person played this build or reviewed the turn by eye.
- Runs covered one GPU. Nothing ran in release.
- `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md` and `docs/BACKLOG.md` are left for the rollup.
