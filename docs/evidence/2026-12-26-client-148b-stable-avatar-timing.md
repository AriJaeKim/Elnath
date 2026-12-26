# Stable avatar timing (148-B, M1 B186)

Code and tests at `4070de35c08f57097bb5142f7849a24fd745d23e`, based on `3fc4fe9caf860a3084e08d0863effd6324f9ab01`.

## Behavior

`DressingRoom::dress` resolves the actor after queued spawns. Players use the simulation slot (solo 0, snapshot owner or remote `Who::Actor`). Residents use a separate slot namespace shared by solo and network avatars. A preview without an actor uses seed 0. The rig's immutable seed sets Aster's breathing phase and initializes the facial generator for scheduled and gaze-triggered blinks. Custom rigs return idle channels to authored tracks and reuse the released strings.

## CPU evidence

- The rig test compares all three chest scale components and blink weights by float bits for 720 frames at 60 Hz. It changes entity order and clothing slot, reloads the rig, then replaces the actor with the same ID. A different player ID changes both traces. The custom rig repeats its own blink trace and releases weights below 0.001.
- Two runs per rig type each measured 0 allocations over 720 warmed expression frames with gaze jumps, blinks and vowel overrides (2,880 measured frames). The counter covers `Performance::advance` and weight sampling on the test thread. Rig creation, first use of channels and the full renderer are outside this measurement.
- Same presentation clock samples and inputs are required. Respawn restarts the deterministic facial sequence. The tests simulate reconnect by recreating the actor. No live server, GPU capture or human playtest was run.

## Checks

Cargo used two build jobs, an empty `RUSTC_WRAPPER` and debug info disabled for dev and test. The focused suite used three test threads and the replay checks used one.

| Command | Result |
| --- | --- |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- expression:: secondary:: avatar::` | 203 passed (11 avatar, 26 expression, 166 secondary), 0 failed, 2 ignored, 0 measured, 753 filtered out |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- live::tests::locomotion_and_secondary_motion_leave_jump_and_walk_digest_unchanged live::tests::wind_and_expression_previews_leave_replay_unchanged` | 2 passed, 0 failed, 0 ignored, 956 filtered out |
| `cargo clippy --locked -j 2 -p elnath_client --bins --tests -- -D warnings` | 0 warnings, 0 errors |
| `cargo fmt --all -- --check` | 0 formatting differences |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `git diff --check` | 0 whitespace errors |

The first run exposed a first-blink allocation and two comparisons that overlooked custom-channel release. The corrected run above preallocates the blink key and checks both exact same-rig traces and the custom release threshold.

The two ignored tests are the release-only spring and cloth cost benchmarks. The read-only `python -I -B tools/generate_architecture_map.py --check` reported a stale map. The rollup owns regeneration and updates to the feature catalog, systems list and backlog to avoid conflicts with #147.
