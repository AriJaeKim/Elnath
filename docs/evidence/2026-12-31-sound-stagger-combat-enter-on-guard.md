# CombatEnter starts 45 ms after a coinciding Guard cue

- Date: 2026-12-31 JST
- Tested commit: eee0af369b0f0301e7ff03a6e77bbc9cfce46e23
- Base: main at 56462b8f958be43aa25c7d4de9d8be723be9e8a0
- Host: Windows 11, CPU only, debug. `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`, dev and test debug info off.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | none |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | none |
| `cargo test -p elnath_client --bin elnath_client sound:: -- --test-threads=2` | 43 | 0 | 2 ignored: `mixer_routes_and_mutes_live_sinks` (needs an audio output), `profile_mixer` (release timing profile); 1486 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | none |
| `python -I -B tools/audit_privacy.py` | pass, exit 0, 0 findings | 0 | none |

## Callers checked

- `practice::fight` (`FixedUpdate`) writes `Cue::Guard` for a `Blocked` strike. Read, not edited.
- `sound::combat_edges` (`PostUpdate`) writes `Feedback::CombatEnter`. `sound::playback` runs after it in the same schedule, so both are unread when it runs. `a_guard_in_the_same_update_holds_combat_enter_back_45_ms` drives the real combat edge with an `EncounterAudio` and writes `Guard` as a message; it does not run `practice::fight`.
- `sound::playback` is the only reader of `Bank::feedback` and of the new `Bank::combat_enter_after_guard`.
- A search of the client found no system outside `sound.rs` tests that inserts `EncounterAudio`.

## Limitations

- Not reachable in play. Nothing in the desktop inserts `EncounterAudio` (Audio `A2`), so `CombatEnter` is never sent. The catalog row is **Tests only**.
- The practice dummy is struck in the sanctuary, where `EncounterAudio` reports intensity 0. Wiring `A2` alone may not make a `Guard` and a combat entry overlap.
- The checks compare PCM, voice slots and fake sinks. No audio device, GPU run or human listening trial. The 45 ms gap has not been judged by ear.
- The two clips are started by separate Bevy sinks. Their offset on a real output device was not measured.
- The delayed clip holds its voice slot 45 ms longer while it plays out. The flood test compares admission with the plain clip across updates in which no sink finishes.
