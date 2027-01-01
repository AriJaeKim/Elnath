# Desktop region feedback and stall purchases

## Rebase onto PR #246

The new base is `db35b58389b97e0e67ae614cde986b26ac1f969f`. The implementation replayed as `c42e9ff376f4f7492552bef14f0b650094a2fd88`, the first evidence commit as `657de390429b69e88811f6288b7adae37dd6edca`, and the R1 implementation as `d33a0e435f471e2f2f9df1bf0ffa07d148ee4fb3`. All eight Rust files modified by this PR match the pre-rebase tip byte for byte. The measurements below refer to the original commits. See the PR description for checks on the rebased tip.

2027-01-01 JST. Implementation `d8b4f6aea28409663d326b7c010ea9206eecce49` on `76bc851f68a8f8e459b74de957dec12b2ee412e8`. Windows CPU tests, two Cargo jobs, dev and test debug info disabled.

## Callers and limits

- Solo `live::advance` and connected `online::receive` observe the Combat XP award from damaging melee hits. Each observed increase sends one light impact to the existing mixer and bounded camera shake. Batched awards can sound once. A hit without an XP increase cannot be heard through this path.
- Craft feedback follows the journal result or ordered settlement of the completed submission. Wildlife warnings follow per-slot changes in active deltas or the replicated region board. Initial observations stay silent. Mute and silent capture use the existing playback controls. The camera and mixer write no simulation state.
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

## R1 corrections

- Date: 2027-01-01 JST
- Tested commit: `d3cd180f24d1682ef14efd7b5353e0570dcdfa9f`
- Base: `feat/client-live-wiring-audio-and-stall-buy` at `4cbdb25fe1a2cba0166bd59b40ad2282f5024e8b`
- Host: Windows CPU, unoptimized test profile, two Cargo jobs, two test threads, debug info off.

### Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass (exit 0) | ? | ? |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | ? | ? |
| `cargo test -p elnath_client --bin elnath_client -- --test-threads=2` | 1570 | 0 | 11 (8 release profiles, 2 Vulkan, 1 audio device) |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | ? | ? |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | ? | ? |
| `git diff --check HEAD^ HEAD` | pass (exit 0) | ? | ? |

Full suite 1752.74 s, stdout SHA-256 `594f447bc31801f1227af194081523b20d743e64693e92c644fc10b681700b89`. Test executable SHA-256 `ab487be7829a9720d8aedf950d369a0cd6c3c3d2d167847740232aab94b87da1`.

### Callers checked

- `stall::refresh` and `input` retain the selected ID when another sale shifts its position. Losing the piece clears the offer until explicit reselection. The four stall tests cover real journal sales, wrapping, empty stock, panel ownership, connected absence and purchase replay.
- `online::receive` retains completed craft cues across subsequent input and consumes them once `Owner::settled` reaches the sequence using wrap-aware comparison. `rejected_craft_waits_for_ordered_result_after_tick_ack` injects an early ack via `online::deliver` and observes silence followed by one failure. Normal solo and connected craft steps and the replay hash test passed.
- The desktop still submits semantic intents through the existing journal. No dependencies, assets, simulation or wire changes.

### Performance and limits

The expired prompt reuses its string and the connection reserves one second of cue storage before receiving. A longer backlog can grow the queue. The CPU turnover test including fixture setup took 6.22 s before these allocation changes (`fcb2f758`) and 7.13 s after (same test run directly from the hashed executable). Single samples under variable host load cannot isolate frame cost. GPU p95, allocation profiling, physical audio, human play and cross-frontend save interchange were not measured. Independent review of the new head remains pending.

An earlier test edit failed borrow checking and was corrected. CPU guards stopped two builds and one full attempt. Another run was interrupted before completion. The complete run paused and resumed during CPU spikes. A separate timing-only Cargo rebuild was stopped and replaced by the direct executable run.
