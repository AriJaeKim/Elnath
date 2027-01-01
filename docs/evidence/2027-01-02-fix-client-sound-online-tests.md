# Fix the guard-sound test and the online seating tests

- Date: 2027-01-02 JST
- Tested commit: 1f381f625a771d649288be36d5863ade169a0e03
- Base: `main` at f7efb8cf71ea32163b3f9ea579059af93db9b81b
- Host: Windows 11, Ryzen 7 7800X3D, CPU only, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`

## Root causes

**`sound::tests::a_hit_from_behind_a_raised_guard_sounds_no_block`: stale expectation.** #260 makes an unblocked hit interrupt the current action and apply a flinch. `connecting_hit_interrupts_startup_and_rear_guard_while_frontal_guard_avoids_flinch` in `elnath_sim` asserts that on purpose. The client test still expected `Guard` after a hit from behind. It now checks that the guard is up until the hit, then that the fighter is `Neutral` with `flinch_ticks > 0`. The checks for no staggered voice, no `Cue::Guard` and one `CombatEnter` are unchanged. `sound::blocks` was already correct. Only its comment changed.

**`online::tests::receive_*`: wall-clock handshake with a fixed number of updates.** The tests never set `TimeUpdateStrategy`, so the handshake ran on real time while the loop allowed 40 updates. A faster host gets less real time into 40 updates and never seats. There is no port, thread or global-state conflict: the link is in-process and the failures also occur at `--test-threads=1`. `snapshot_read_rejects_mismatched_stamp_and_owner_world_id` had the same fault and is fixed too. All three now use `live::tests::seat`, extracted from `connect`, which advances one tick per update.

A temporary build, not committed, measured the seating:

| Clock | Updates to seat | Real time at the last update |
|---|---|---|
| Wall, no pause (3 runs) | 43, 40, 41 | 120, 120, 121 ms |
| Wall, 5 ms pause per update | 13 | 136 ms |
| Wall, 20 ms pause per update | 7 | 193 ms |
| Manual, one tick per update | 10 | 74 ms |

The same build made `sound::blocks` ignore the guard state and combo count. The updated sound test failed on it, as it should.

## Failures on the base

Six runs per cell. Every online failure was the client not being seated.

| Filter | Failed, 1 thread | Failed, 2 threads |
|---|---|---|
| `a_hit_from_behind_a_raised_guard_sounds_no_block` alone | 6 of 6 | 6 of 6 |
| `receive_records_last_crossing_tick_…` alone | 1 of 6 | 4 of 6 |
| `receive_records_same_tick_world_generation_…` alone | 0 of 6 | 0 of 6 |
| `online::tests::`, runs with any failure | 6 of 6 | 0 of 6 |

In the six single-thread `online::tests::` runs, the crossing test failed 4 times, the generation test 5 times and the `snapshot_read` test 5 times.

## Commands

The test rows ran the binary built by `cargo test -p elnath_client --bin elnath_client --no-run` directly, from `crates/elnath_client`. It was built from the same source just before the commit.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `elnath_client sound::tests:: --test-threads=2`, 5 runs | 48 each | 0 | 2 ignored each |
| `elnath_client online::tests:: --test-threads=2`, 5 runs | 7 each | 0 | 0 |
| `elnath_client online::tests:: --test-threads=1`, 5 runs | 7 each | 0 | 0 |
| `elnath_client introspect help carried_props sound::encounter online live::panels live::profile --test-threads=2` | 135 | 0 | 1 ignored |
| `live::` tests outside `panels` and `profile`, by exact name in two halves, `--test-threads=2` | 47 + 47 | 0 | 0 |
| `cargo fmt --check` | pass, exit 0 | | |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B tools/audit_provenance.py` | pass | | |
| `git diff --check` | pass, exit 0 | | |

The five sound runs were split over two concurrent processes, three and two in a row. The five two-thread online runs were consecutive and shared the host with a sound run.

## Callers checked

`live::tests::connect` now calls `seat` with the same update order as before. Its callers in `live`, `introspect`, `help_tests`, `carried_props_tests`, `sound` and the `live` panels are in the runs above. No shipped code changed apart from one comment.

## Limitations

The full 1,634-test client suite, other crates and GPU runs were not run. No person played this. Performance pass: N/A, no runtime code changed.
