# Audio A1 transitions and crafting cues

2026-12-26 JST · CPU-only client checks

Tested commit `40f1c085b36da33fd13183d74094fb46204d3bae` on `origin/main` at `8a398853f44309799afb9c59da61819e1006fef1`.

## Behavior checked

- `sound::conduct` reads the optional `EncounterAudio` resource alongside `Sky`. Sanctuary suppresses combat intensity and preserves the current weather and hour. Withdrawing a threat before a pickup restores the original rest for all four pickup lengths.
- The storm, combat and sanctuary test renders the score through dusk, checks both channels against the bus ceiling and checks each gain step. Percussion reaches exact zero when the sky clears. Non-finite gains resolve to zero, and finite targets stay in `[0, 1]`.
- `Feedback` adds ten audio-only clips. Crafting distinguishes start, work, completion and failure. A successful cancel is quiet. Wildlife transitions compare the same animal's `AcousticCue` across observations. The first observation and unchanged states stay quiet.
- The governor holds one score, four ambience loops and at most eleven effects. Finished and missing effect sinks free slots before admission. Mute discards interrupted and incoming effects while the score and ambience fade and keep time.

## Verification

| Command | Result |
| --- | --- |
| `cargo test -j 2 -p elnath_client --bin elnath_client -- sound:: music:: music_bus::` | 43 passed, 0 failed, 1 ignored, 848 filtered out |
| `cargo clippy -j 2 -p elnath_client --bins --tests -- -D warnings` | Passed with zero warnings |
| `cargo fmt --all -- --check` | Passed with zero differences |
| `python -I -B tools/audit_privacy.py` | Zero findings across tracked files |
| `git diff --check` | Zero whitespace errors |

The Rust runs used two build jobs, two test threads, no compiler wrapper and zero debug info for dev and test profiles. The 43 passing tests include 12 director and governor tests, 9 music bus tests and 22 sound tests.

The read-only `python -I -B tools/generate_architecture_map.py --check` returned exit 1 because the map is stale. The rollup will regenerate it.

## Limits and integration

The live output test `mixer_routes_and_mutes_live_sinks` was ignored. No listening session, device timing measurement or GPU playtest was performed. The sample ceiling covers the music bus. Final device mixing with effects and dialogue remains unmeasured.

A2 supplies the desktop encounter snapshot and writes crafting and wildlife feedback after the rollup. These tests inject those inputs. The rollup owns the architecture map, feature catalog, systems list and backlog refresh.
