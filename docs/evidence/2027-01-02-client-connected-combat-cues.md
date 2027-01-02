# Combat sounds in connected play

- Date: 2027-01-02 JST
- Tested commit: 6d021327569220413e9a73811377de30927a0b6b
- Base: main at df92a28ded5c42fe1623bc41b2772ddcadb3155b
- Host: Windows 11 Pro, debug build, no GPU run

## Commands

Cargo ran with `CARGO_BUILD_JOBS=2` and `CARGO_PROFILE_DEV_DEBUG=0`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client sound:: -- --test-threads=2` | 60 | 0 | 2 ignored (`mixer_routes_and_mutes_live_sinks` needs an audio output, `profile_mixer` is a release timing profile), 1634 filtered out by name |
| `cargo test -p elnath_client --bin elnath_client online:: -- --test-threads=2` | 10 | 0 | 0 ignored, 1686 filtered out by name |
| `cargo test -p elnath_client --bin elnath_client voice:: -- --test-threads=2` | 6 | 0 | 0 ignored, 1690 filtered out by name |
| `cargo test -p elnath_client --bin elnath_client secondary:: -- --test-threads=2` | 270 | 0 | 5 ignored, 1421 filtered out by name |
| `cargo test -p elnath_client --bin elnath_client live:: -- --test-threads=2` | 182 | 0 | 1 ignored, 1513 filtered out by name |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | 0 | 0 |
| `git diff --check df92a28ded5c42fe1623bc41b2772ddcadb3155b..HEAD` | pass, exit 0 | 0 | 0 |

An earlier draft failed clippy on two lints in the new code (`type_complexity`, `chunks_exact_to_as_chunks`). Both were fixed and every command above was run again.

## Callers checked

- `Snapshot::actions` → `encounter::blows` → `Blow`: light and heavy strikes, guard, block, dodge, flinch, guard break and stagger sound once per new action however often the snapshot repeats. A contact does not sound on top of its own posture.
- First sight, a region crossing, a return and a region that is not drawn yet are silent. A departed player is forgotten.
- `encounter::placement`: loudness by distance and a gain for each ear. The local player is centred at full loudness.
- `Blow` → `sound::playback` → `Voice::placed`: a connected strike plays one sound, and its `Cue` is still written for the shake and sparks. The peak sum stays inside the effects budget.
- Solo play: cues still sound and no `Blow` is written.

`elnath_sim`, `elnath_net`, the journal, saves and replay are unchanged.

## Limitations

- No speaker or headphone playtest. The mixer tests use fake sinks. No GPU run, and no person played it.
- CI does not build, lint or test `elnath_client`; it skips the Rust client jobs. The client results above are local only.
- The full workspace tests were not run locally.
- The connected client has no strike or guard key, so those sounds are tested with constructed actions, not a fight through a server.
- A strike sounds when it becomes active, whether or not it lands.
- Several actions by one player inside one update make one sound.
- Placement is fixed when a sound starts. Front and back sound alike, and other players beyond 32 m are silent.
- Flinch, guard break and stagger reuse the strike and guard clips at other speeds.
- A connected block has no camera shake or sparks.
