# Desktop region feedback and stall purchases

2027-01-01 JST. Implementation `d8b4f6aea28409663d326b7c010ea9206eecce49` on `76bc851f68a8f8e459b74de957dec12b2ee412e8`. Windows CPU tests, two Cargo jobs, dev and test debug info disabled.

## Callers and limits

- Solo `live::advance` and connected `online::receive` observe the Combat XP award from damaging melee hits. Each observed increase sends one light impact to the existing mixer and bounded camera shake. Batched awards can sound once. A hit without an XP increase cannot be heard through this path.
- Craft feedback follows the journal result or the completed sequence acknowledgement. Wildlife warnings follow per-slot changes in active deltas or the replicated region board. Initial observations stay silent. Mute and silent capture use the existing playback controls. The camera and mixer write no simulation state.
- At a stocked solo stall within 2 m, `[` cycles and `]` buys using the first three displayed raw slots. The listing ID and payment go through `QueuedIntent`, `RegionJournal::submit` and the simulation's existing Buy validation. No connected listings are available. The new prompt and success text are English.
- No GPU, physical audio, human playtest or terminal save interchange run. No protocol, simulation, save schema or asset change.

## Checks

`cargo fmt --check` exited 0 with no output. `cargo clippy -p elnath_client --all-targets -- -D warnings` exited 0. `python -I -B tools/generate_architecture_map.py` regenerated the map and `python -I -B tools/generate_architecture_map.py --check` reported `ARCHITECTURE_MAP.md is current`.

`cargo test -p elnath_client --lib -- --test-threads=2` could not select a target.

```text
error: no library targets found in package `elnath_client`
```

`cargo test -p elnath_client --bin elnath_client -- --test-threads=2` ran the client suite. Selected output follows.

```text
running 1577 tests
test introspect::tests::identical_runs_share_hashes_and_inspection_leaves_replay_unchanged ... ok
test live::panels::wilds::tests::connected_board_emits_one_warning_per_calm_to_warning_edge ... ok
test live::panels::stall::tests::buy_press_spends_once_and_journals_the_displayed_listing ... ok
test live::panels::wilds::tests::warnings_follow_individual_slots_and_reset_on_rewind ... ok
test live::tests::craft_audio_follows_each_resolved_step_solo_and_connected ... ok
test shake::tests::a_contact_turns_the_camera_within_limits_and_it_settles_exactly ... ok
test shake::tests::photo_reduced_motion_studio_and_captures_hold_still ... ok
test sound::tests::damaging_region_strike_emits_once_and_replays ... ok
test result: ok. 1566 passed; 0 failed; 11 ignored; 0 measured; 0 filtered out; finished in 1352.26s
```

The eleven ignored cases cover release benchmarks, two Vulkan captures and a local audio device check. Full test stdout SHA-256 `eab449cdaade1398a88236786e80a44aada0638170e3726bee72b2309b4532f5`.

Two build attempts ended before tests, including a CPU guard stop at 96%. The first complete run before the final panel names had 1565 passed, 1 failed and 11 ignored. The scene hash differed at `introspect.rs:1602` after replay and simulation hashes matched. The combat and practice roots shared a sort key. Naming the stall alone still failed once in two trials. Naming the combat root as well gave 8/8 isolated passes and a green full run.
