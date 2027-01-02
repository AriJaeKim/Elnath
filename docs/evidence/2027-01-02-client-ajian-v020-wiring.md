# ajian-motion 0.2.0 jump in the live gait

- Date: 2027-01-02 JST
- Tested commit: e7953bbe980554abfa275d8b88e021a86c08683c
- Base: main at fc4cccecded1c2440a127a6c9fdd6fa73262aaa9
- Host: Windows 11 Pro, unoptimized debug, CPU only. `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`.

## Commands

The filters overlap, so the counts do not add up to a total.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test -p elnath_client ajian -- --test-threads=2` | 48 | 0 | 1 ignored by default |
| `cargo test -p elnath_client locomotion -- --test-threads=2` | 165 | 0 | 0 |
| `cargo test -p elnath_client conversational_hands -- --test-threads=2` | 11 | 0 | 0 |
| `cargo test -p elnath_client gait -- --test-threads=2` | 68 | 0 | 0 |
| `cargo test -p elnath_client climbs_reversals -- --test-threads=2` | 1 | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo fmt --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass | 0 | 0 |
| `git diff --check HEAD^ HEAD` | pass, exit 0 | 0 | 0 |

The full client suite was not run.

## Callers checked

- `secondary::solo` and `replicated` reach `Gait::advance`, which calls `Skills::take_off` on a takeoff above 3 m/s and `Skills::fly` each tick. `locomotion::pose` reads `Skills::leap` for the trunk, head and arms. Stairs, reversal and landing use the held samplers.
- `a_live_jump_moves_the_upper_body_and_leaves_the_legs_alone`: pelvis, legs and shoes are bit-identical with and without the jump skill.
- `a_dash_dodge_landing_or_teleport_ends_the_jump_and_a_fall_never_starts_it` covers release.
- `held_samples_match_the_plain_ones_bit_for_bit` compares the held and plain samplers.
- `climbs_reversals_jumps_and_landings_leave_digest_and_saves_unchanged` plays a solo client with a rig against one without. Simulation digest, simulation save and journal save were identical.

Motion measured on `2d7ecdfe`, the same change before its rebase onto the base above:

| Measure | Value | Test limit |
|---|---|---|
| Run takeoff arm speed | 8.2 rad/s | 9 |
| Run takeoff change per tick | 5.6 rad/s | 6 |
| Run landing arm speed | 12.6 rad/s | 13 |
| Run landing change per tick | 5.7 rad/s | 7 |
| Arm raise in a jump | 0.52 to 0.53 rad | above 0.3 in the replay test |

The first draft broke the takeoff and landing limits. The jump's rise and release were slowed until it passed. The existing limits were not changed.

## Performance

- `jumping_never_allocates` measured zero heap allocations.
- The held samplers reuse the last result when the input is unchanged. Their cells live on the stack.
- Frame time and GPU time: unknown, not measured.

## Good coding practices

- The pinned MIT crate supplies the samplers. No new crate or binary asset. Only `ajian-motion` changes in `Cargo.lock`, to `78bbbde46ac59a9b1ac3d190cddfd8c87906b670`.
- Flight progress comes from vertical speed on the fixed tick, not from presentation time.

## Limitations

- No GPU run, hidden or visible. No person played it or reviewed the motion. No independent review.
- The sampled jump is authored for a rise of 0.35 to 0.42 m. Elnath's jump is about 1 m. Only the timing is stretched.
- `sample_balance_step` does not exist in the pinned revision, so no balance step is wired.
- Vault, ladder, door and seating need a simulation action first. Pickup and terrain would duplicate existing reach and ground fitting.
- The live replay check is solo. The online path shares the gait and was not compared for digests.
- CI does not build the client. These results are local.
