# Hold the tea cup by its handle

- Date: 2027-01-02 JST
- Tested commit: 330bc255560b0dab5e5d72c49a411469a96405b6
- Base: main at 436063cf0f09bcee0d6a5951a6416b30faed0a5d
- Host: Windows 11 Pro, CPU only, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client tea:: -- --test-threads=2` | 19 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client hand_pose:: -- --test-threads=2` | 24 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client locomotion:: -- --test-threads=2` | 155 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client tea_ -- --skip paired_tea --test-threads=1 --nocapture` | 17 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client live::tests::paired_tea -- --test-threads=1` | 1 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | 0 | 0 |

The `locomotion::` filter includes 24 `hand_pose` tests and the whole-sip test. The `tea_` filter overlaps the others. The base commit passed 15 `tea::` tests.

One extra run with the filter `tea` failed to start. Its build could not replace the test program while another run was using it (LNK1104). The two narrower live-play runs above replaced it.

## Measurements

`the_hand_follows_the_cup_by_its_handle_through_whole_sips` presses T and runs two sips (672 ticks) through the real pose systems and `tea::serve`. It uses the bind positions of both bundled avatars. Lengths other than the pinch miss are in the cup's own millimetres, so they do not grow with the avatar.

| Avatar, root scale | Pinch to handle while gripped | Palm to bowl | Fingers to bowl | Fingers to saucer, cup down | Wrist swing | Wrist roll |
|---|---|---|---|---|---|---|
| Traveler, 0.6 | 0.019 mm | 11.4 mm | 0.4 mm | -1.0 mm | 43.4° | 34.9° |
| Traveler, 1 | 0.023 mm | 11.4 mm | 0.4 mm | -0.9 mm | 43.4° | 34.9° |
| Traveler, 1.4 | 0.017 mm | 11.4 mm | 0.4 mm | -0.9 mm | 43.4° | 34.9° |
| Yura, 0.6 | 0.023 mm | 24.1 mm | 1.2 mm | 6.0 mm | 27.0° | 33.8° |
| Yura, 1 | 0.024 mm | 24.1 mm | 1.2 mm | 6.0 mm | 27.0° | 33.8° |
| Yura, 1.4 | 0.023 mm | 24.2 mm | 1.2 mm | 6.0 mm | 27.0° | 33.8° |

A negative distance is an overlap. The traveler's ring finger touches the saucer's rim while the cup is down. The test allows 1 mm there, 0.5 mm of pinch miss, 45° of swing and 36° of roll.

- The cup's foot stays within 0.1 mm of its old path at scale 1, and the raised rim point within 1 mm, with and without the sip tilt (`tea_wrists_track_the_original_targets_with_elbows_on_the_pole_side`).
- The grip is closed from tick 51 to 279. The cup is off the saucer only between ticks 54 and 276. It is within 0.1 mm of the seat at tick 276 and whenever it is down.
- `CUP_HANDLE_M` is within 0.1 mm of the middle of the handle's outer bar in the cup mesh.
- Before the trunk's lean was passed to the solver, the same test measured a pinch miss of 2.3 mm at scale 1 and 3.2 mm at 1.4.
- Bodies modelled at 0.6 of the size with a full-size cup reach 46° of wrist roll. No bundled avatar has those proportions. The unit test allows 50° there.
- The tea solver and cup placement make no heap allocation over 400 steps (`holding_tea_never_allocates`).

## Callers checked

- `locomotion::pose` → `Skeleton::tea_hold` → `tea::Reach::hold` → `ik::solve_two_bone_ik`: whole-sip test and `tea_break_poses_clinks_and_leaves_replay_unchanged`.
- `locomotion::pose` → `Hands::blend_hands` with `hand_pose::Tea`: the `hand_pose` tests and the whole-sip test.
- `tea::serve` → `Skeleton::tea_hands`, `Hold::carried`, `held_wares`: whole-sip test.
- `carried_props` still uses `Skeleton::grips` for the bundle and the hammer: its tests are in the `locomotion::` run.
- `Preset::Cup` and `CUP_GRIP_M` had no other callers and are gone.

## Gates

- **Performance:** two arm solves for the cup arm instead of one, run once in `pose` and once in `serve`, and only during a tea break. No allocation in the solver. Frame time was not measured.
- **Coding practice:** the cup arm uses the shared IK solver and the saucer's roll split. No dependency, asset, command, save or replay change. `elnath_sim` is untouched.

## Not run

- The rest of the `elnath_client` tests and the other crates.
- A GPU run and a human playtest. Nobody has looked at the grip on screen.
- Skinned finger meshes. The clearances treat each finger link as a tube with a measured radius.
- Avatars from outside the repository. A hand without index finger or thumb bones falls back to the old bowl point.
