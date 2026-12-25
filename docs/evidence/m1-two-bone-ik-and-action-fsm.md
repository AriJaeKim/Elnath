# Two-bone IK and one action state machine for the practice bout

- Date: 2026-12-25 JST
- Tested commit: 7ec5970a2f0dc69522bf8d7af0a17bfebd149f06
- Base: main at 94645d3910886a651b5c870d6837d8bcd8920b35
- Host: Windows 11 Pro 10.0.26300, Ryzen 7 7800X3D, debug build with `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_BUILD_JOBS=4`. CPU only.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --workspace --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test -p elnath_client --lib` | cannot run, exit 101 | `no library targets found in package elnath_client` | The row below runs the same unit tests from the binary target |
| `cargo test --locked -p elnath_client --bin elnath_client --no-fail-fast -- --test-threads=4` | 559 | 0 | 6 ignored: 2 Vulkan, 1 audio output, 3 release timing |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/test_architecture_map.py` | 7 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | 0 | 0 |

New tests: 13 in `ik.rs`, 7 in `action_fsm.rs` and 3 in `practice_tests.rs`.

## Behavior against the old rules

`the_state_machine_keeps_every_tick_of_the_old_rules` runs the previous ready, swing and recover rules beside the new machine for 24 seeds of 5,000 ticks with random strikes, guard changes, dodges, work, walking and distance. Every tick must agree on when a cue sounds and on the arm during recovery and rest. During a swing the arm is compared with the old values at ticks 0, 4, 6 and 8. The dummy's flinch and hitstop must equal its `HitReaction`.

The existing practice tests kept their assertions. Four mechanical edits were needed: three reads of `bout.phase` became `bout.action.phase()`, and the test `Attacker` gained its three new fields.

## Performance

`solving_never_allocates` (20,000 solves) and `events_never_allocate` (10,000 events) count 0 heap allocations.

Release timing, 15 runs of 1,000,000 calls, on one busy desktop:

| Function | Median | Min | Max |
|---|---|---|---|
| `solve_two_bone_ik` | 179.2 ns | 170.0 ns | 262.3 ns |
| `foot_ground_ik` | 283.0 ns | 275.1 ns | 315.0 ns |
| `ActionFsm::apply` | 7.6 ns | 7.4 ns | 8.2 ns |

`ActionFsm` is 6 bytes. The timing crate is not in the repository. It compiled the two committed files against glam 0.33.12 with a stub for the three `elnath_sim` constants and the weight enum. It does not measure a game frame.

## Callers checked

- `ActionFsm`: `practice::fight` → `Bout::tick`, with real key input in `the_live_machine_follows_the_region_dodge_the_walk_and_the_tea_break` and the existing live tests. The journal replays to the same result.
- `Bout::blow`: `secondary::solo` → `Gait::blow`, through the existing arm tests.
- `ik.rs`: none. Its caller, `locomotion.rs`, was outside this slice.

## Limitations

- No GPU run, no human playtest and no one has watched the motion. The Vulkan suites in `crates/elnath_client/tests` were not run.
- Workspace crates other than `elnath_client` were linted but their tests were not run. They are unchanged.
- The IK is tested on computed limbs, not a VRM rig. A foot is exact for ground 0.30 m below to 0.24 m above its animated height on slopes up to 40 degrees. On a higher step the 90 degree joint limit can leave the ankle short.
- `foot_ground_ik` samples one ground point per foot. It has no toe contact, foot lock or smoothing over time.
- Targets closer to the root than 0.1% of the limb, or beyond its reach, are not met. Joint positions are exact to 0.1 mm only near the origin of their space.
- The traveler has no guard key and is never struck, so those states run for the dummy or in tests only.
- The guard cancel window and the full recovery dodge window are provisional.
- `statig` was not benchmarked, and the ozz-animation source was not opened.
