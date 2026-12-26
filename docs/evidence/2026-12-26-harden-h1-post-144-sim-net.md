# H1: restore, disconnect and craft update fixes after PR #144

- Date: 2026-12-26 JST
- Tested commit: 8666bacc81db6cda6e6e13f32f91de5d244061c3
- Base: `origin/main` at be88d90c11d812576fbecb6cf4a1f5418fc76b0a
- Host: Windows 11 Home, Intel Core i7-11370H, rustc 1.100.1. Debug build. No GPU.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | | |
| `cargo clippy --locked -j 2 -p elnath_core -p elnath_sim -p elnath_net --all-targets -- -D warnings` | pass, exit 0 | | |
| `cargo test --locked -j 2 -p elnath_core -p elnath_sim -p elnath_net` | 804 | 0 | 26: 8 need a live PostgreSQL, the others are opt-in timing profiles or long sweeps |
| `python -I -B tools/audit_save_compat.py --check-repo --save-json crates/elnath_sim/tests/fixtures/248fc13-region.json --save-json crates/elnath_sim/tests/fixtures/248fc13-atlas.json` | pass, exit 0 | | |
| `python -I -B tools/audit_privacy.py` | pass, exit 0: 0 findings | | |
| `git diff --check` | pass, exit 0 | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |

Tests by crate: `elnath_core` 112 passed; `elnath_net` 217 passed, 11 ignored; `elnath_sim` 475 passed, 15 ignored.

## Findings

| Finding | Behaviour now | Test file |
|---|---|---|
| P1-1 | A journal records the tick living state was enabled and replays earlier ticks at revision 0. Tick 0 is omitted. | `elnath_sim/tests/session.rs` |
| P1-2 | Restore refuses populated living state under another revision. A load that upgrades the revision drops the cached region JSON and hash. | `elnath_sim/tests/living_seam.rs` |
| P1-3 | A saved craft session must belong to its slot, use no catalyst and match the inputs still in the pack. | `elnath_sim/tests/mastery_craft.rs` |
| P1-4 | Escrow posters must exist and match the card's author, cards must match the region, and each funded card has exactly one escrow. | `elnath_sim/tests/civics.rs` |
| P1-5 | Aim components are widened before negation. | `elnath_sim/tests/melee.rs` |
| P1-8 | A disconnect ends that player's Training Spirit encounter at the next step, and the zone recording replays it. A craft session keeps running. | `elnath_net/src/server.rs` |
| P2-10 | `FORAGE_HARVEST` is refused during a craft session. | `elnath_sim/tests/mastery_craft.rs` |
| P2-11 | `fighter_in_combat` includes a Training Spirit encounter. | `elnath_sim/tests/progression.rs` |
| P2-13 | Previews and the process window wait for the 10 Hz craft interval. | `elnath_net/src/server.rs` |

## Callers checked

- `Simulation::restore`, `Atlas::restore` and `Session` replay: the tests above, the committed `248fc13` saves and the `e24e76e` recording. Untouched revision 0 saves keep their bytes.
- `ZoneServer` step, disconnect and `replay`: the server unit tests and `seeded_replay`. The `net_perf` hashes of replicated state and saved files match without new pins.
- `Seat::update_owner`: an idle Herbal Tonic sends at most 10 updates in any 60 ticks. A preview that appears or disappears still counts as an immediate event.

## Performance

- The new checks run on restore, on disconnect or once per foraging or class intent. Each server step also reads one flag per seat.
- Idle craft updates fall to at most 10 a second. The protocol stays at version 12 with no wire field added.
- No timing profile was run.

## Good coding practices

- No new dependency, `unsafe` or `RegionIntent` variant.
- `Frames` changed from a type alias to a struct that also holds encounter exits, and `NoticeEscrow` is now exported. Both are Rust API changes only.
- `net_perf` hashes the recorded runs as before and now asserts that no exits were recorded.
- Independent blind review: not done. It is due before the rollup.

## Limitations

- A refine or temper step that changes only the previews, the window or the running counters can reach its owner up to 6 ticks (100 ms) late. Start, finish and cancel are still immediate.
- A save that holds a craft session with a catalyst is refused. Starting one was already refused, because no catalyst has a cost yet.
- The server tests drive the zone in process. No real client was disconnected during an encounter.
- `elnath_client` was not built or tested, the ignored tests were not run, and nobody played this.
