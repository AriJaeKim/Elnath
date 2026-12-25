# Hands, face and gesture wiring

- Date: 2026-12-25 JST
- Tested commit: `c2e1e16f41c82624e85647c2e75460f64862f13f`
- Base: `origin/main` at `94645d39`
- Host: Windows 11, Ryzen 7 7800X3D. CPU tests only, no GPU run.
- Load: RAM peaked at 77%. CPU went over the 95% limit for this host in several samples (up to 100%), so the test processes were limited to 13 of 16 logical cores partway through.

## Commands

Cargo ran with `CARGO_BUILD_JOBS=5` and `CARGO_PROFILE_DEV_DEBUG=0`. The client test binary ran as three parallel processes: `locomotion::`, `live::` and everything else.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked --offline -p elnath_client`, unit tests | 554 | 0 | 6: two need Vulkan, one an audio output, three are timing profiles |
| The same, `motion_qa`, `qa_suite` and `render_qa` | 2 | 0 | 15: need Vulkan |
| `cargo test --locked --offline --workspace --exclude elnath_client` | 516 | 0 | 26: eight need a live PostgreSQL, the rest are long sweeps or timing profiles |
| `cargo clippy --locked --offline --workspace --all-targets -- -D warnings` | pass, exit 0 | | |
| `cargo fmt --all -- --check` | pass, exit 0 | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B tools/test_architecture_map.py` | 7 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0: 884 crates, 42 assets, 0 errors | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |

`cargo test -p elnath_client --lib` cannot run, because the client is a binary crate with no library target. The unit tests above are the same tests. `tools/test_textures.py` was not run because Pillow is not installed on this host. No texture changed.

## Performance pass

`crate::heap::allocs` counts heap allocations on the calling thread.

| Path | Allocations |
|---|---|
| `Gait::advance` and gesture sampling, 300 ticks | 0 |
| `Gestures` alone (`a_running_track_never_allocates`) | 0 |
| `Layer::advance` (`hands_never_allocate`) | 0 |
| Face correction with a moving camera | 0 |
| 100 whole Bevy updates, idle and during a gesture | about 610 each, all from Bevy's own update |

The last count varies by a few between runs, so that test allows less than one allocation per two updates. CPU time per frame was not measured.

## Continuity

Measured on the CPU rigs of Aster and Yura, on flat ground and 25% grades.

| Case | Legs, peak rad/s | Change per frame | Upper body, peak | Change per frame |
|---|---|---|---|---|
| Any gesture from a stand | 2.1 | 0.4 | 2.8 | 1.8 |
| Leaving a gesture by a dodge, +25% grade | 26.7 | 16.4 | within 9.5 | within 5.8 |
| The same dodge with no gesture | 27.0 | 14.7 | | |
| Leaving a gesture by a run, +25% grade | 24.3 | 17.9 | within 9.5 | within 5.8 |
| The same run with no gesture | 24.8 | 15.3 | | |

In a standing gesture the soles stay within 2 mm of the ground and the feet slide less than 4 mm. Leaving a gesture on a grade raises the leg's worst change per frame by up to 2.6 rad/s over the same move without one.

## Good coding practices pass

- One new file, `gesture_track.rs`. No new dependency, asset, `unsafe`, or change to the simulation, protocol, saves or `Cargo.lock`.
- Missing chest, neck, shoulder, finger and expression roles are skipped or folded into a neighbour, with no `unwrap` or `expect` on a runtime lookup.
- `gestures_follow_the_game_and_leave_replay_unchanged` compares the digest of a session with and without the gestures.
- One existing test changed. `village_keys_gather_craft_gift_newest_and_replay` now checks the head 100 ms later, because the offer starts the head after the hands. Its limit is the same.

## Callers checked

- `locomotion::react` for greetings, gifts, orders, thanks, gathered bundles and forged tools.
- `secondary::solo` and `replicated`, which call `Gait::advance`.
- `tea::drink`, `tea::serve` and `locomotion::pose`.
- `expression::animate` on the player and on residents.

## Limitations

- Nobody has reviewed the gestures, the carry, the cup grip or the face correction by eye, and there is no GPU capture. Connected play was not checked visually.
- The game has no cheer action. The happy reply to a gift, order or thanks plays the offer and the bow.
- No bundle or tool is drawn in the hands. Only the tea cup and saucer are real props.
- The carry lasts through a walk only if it starts in the first 0.62 s after pickup, and ends after 8 s.
- No bundled rig has the optional brow and cheek shapes. Yura gets the lids only, and Aster has no expressions.
- Once written, a lid weight stays in the overrides and would mask a VRMA track of the same name. No bundled clip has one.
- Ending a tea break releases the arms and fingers at once, as before, while the stance eases out.
- This file uses the name the task asked for, without the usual date prefix.
