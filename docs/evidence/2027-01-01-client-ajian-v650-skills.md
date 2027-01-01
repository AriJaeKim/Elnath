# Ajian stair, reversal and crouch skills in the live gait

- Date: 2027-01-01 JST
- Tested commit: e09c9bcdc3ad6ec2c8d0b10d3897f39dfce90e64
- Base: main at f7efb8cf71ea32163b3f9ea579059af93db9b81b
- Host: Windows 11 Pro, unoptimized debug, CPU only. `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`.

## Commands

The client suite ran as five disjoint shards. Together they cover all 1,664 tests.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test -p elnath_client --bin elnath_client locomotion:: -- --test-threads=2` | 154 | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client live:: -- --test-threads=2` | 174 | 0 | 1 ignored by default |
| `cargo test -p elnath_client --bin elnath_client secondary:: -- --test-threads=2 --skip locomotion:: --skip live::` | 267 | 0 | 4 ignored by default |
| `cargo test -p elnath_client --bin elnath_client -- --test-threads=2 --skip locomotion:: --skip live:: --skip secondary::` | 1036 | 4, see below | 6 ignored by default |
| `cargo test -p elnath_client --test motion_qa --test qa_suite --test render_qa -- --test-threads=2` | 3 | 0 | 15 ignored by default |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo fmt --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, 62 assets and 899 crates | 0 | 0 |
| `git diff --check HEAD^ HEAD` | pass, exit 0 | 0 | 0 |

### Failing tests compared with the base

Both commits ran these four tests ten times each, side by side, with `--test-threads=1`.

| Test | Full run | Tested commit | Base |
|---|---|---|---|
| `sound::tests::a_hit_from_behind_a_raised_guard_sounds_no_block` | failed | failed 10 of 10 | failed 10 of 10 |
| `online::tests::receive_records_last_crossing_tick_and_blocks_duplicate_same_tick_flip` | failed | failed 1 of 10 | failed 1 of 10 |
| `online::tests::snapshot_read_rejects_mismatched_stamp_and_owner_world_id` | failed | failed 1 of 10 | failed 1 of 10 |
| `online::tests::receive_records_same_tick_world_generation_advance_and_rejects_rollback` | failed | failed 1 of 10 | failed 0 of 10 |

The last one failed 6 of 6 on the earlier base `fbc91ee4c0615198908c694d8a1e3b3d6e50a907`. The sound test expects a fighter struck from behind to keep its guard. The three online tests got no seated client within 40 updates. This change touches neither `sound.rs`, `online.rs` nor any simulation or network code. The causes were not investigated and the tests were not changed.

## Callers checked

- `secondary::solo` and `replicated` reach `Gait::advance`, which feeds `PivotTurn::update`, `Skills::reverse` and `Skills::advance`. `locomotion::pose` reads `Skills::stairs`, `Skills::brace` and `ajian_skills::landing`. These call `sample_stair_phase`, `sample_reversal` and `sample_crouch_move`.
- `climbs_reversals_and_landings_leave_digest_and_saves_unchanged` plays a solo client with a rig against one without. It peaked at grade 0.277, reversal pitch 0.289 rad and landing depth 0.489. After each of seven legs the simulation digest, simulation save and journal save were identical. The journal then replayed.
- `a_climb_lifts_the_swinging_shoe_and_keeps_the_planted_one_down`: at grades of 0.25 up and down, walking and running on two rigs, planted soles were off the ground by 0.00 mm at worst. Swinging shoes rose 15.6 to 23.8 mm more.
- `a_live_reversal_braces_into_the_turn_without_a_pop`: peak spine speed 6.9 rad/s, peak change 2.1 rad/s per tick, peak roll 0.128 rad into the turn, peak drop 56 mm.
- `sampled_skills_are_finite_unit_poses_for_any_input` and `bad_speeds_and_climbs_never_reach_the_skeleton` cover finite unit quaternions, including NaN and infinite inputs.
- `PivotTurn::bank_rad` had one caller, `pose`. Both are updated.

## Performance

- `climbing_reversing_and_landing_never_allocate` measured zero heap allocations in the tick and pose path.
- The samplers run on fixed-size arrays. Flat ground adds exactly nothing.
- Frame time and GPU time: unknown, not measured.

## Good coding practices

- The pinned MIT crate supplies the samplers. No new crate or binary asset. `Cargo.lock` changes one source line.
- The reversal brace replaces the fixed pivot bank, which leaned out of the turn.
- The dependency URL follows the repository rename to `ajian-motion-rs-realtime-engine`. That URL served the pinned revision `2b9f3fbc18bceb2c054f7eac7e6b2829702360e8`.

## Limitations

- No GPU run, hidden or visible. No person played it or reviewed the motion. No independent review.
- `skills::jump` and `skills::vault` have no caller. The pinned revision has no `sample_balance_step`, so no balance step is wired.
- The live replay check is solo. The online path shares the same gait and was not compared for digests.
- An exact half turn has no left or right side. The reversal test turns 3.0 rad.
- CI does not build the client. These results are local.
