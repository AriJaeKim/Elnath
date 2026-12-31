# Audio A2: live `EncounterAudio` and the solo block cue

- Date: 2026-12-31 JST
- Tested commit: 82f8c5fb803ec0fb0f231a4961d1836a5fa393f0
- Base: main at 69b330c121504877cf59825f1d0a03c8096000be
- Host: Windows 11 Home, CPU only, debug (`CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`, dev and test debug info off)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client sound:: -- --test-threads=2` | 49 | 0 | 2 ignored (one needs an audio output, one is a release timing profile); 1513 filtered out |
| `cargo test -p elnath_client --bin elnath_client practice -- --test-threads=2` | 26 | 0 | 0 ignored; 1538 filtered out |
| `cargo test -p elnath_client --bin elnath_client live::panels::combat -- --test-threads=2` | 2 | 0 | 0 ignored; 1562 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

The two review regression tests were also run once with their fixes switched off (no combo check, latch ignored) on the same test code, at base `1cd9a969` before the commit was rebased. Both failed: the hit from behind played the staggered entry clip, and the slow frame counted one guard cue and no combat entry.

## Callers checked

- `sound::encounter` (`Update`, registered in `sound::controls`, before `conduct`): run in the live client on fake sinks by the block, slow-frame and sanctuary tests, and in a minimal app by the region test. The online rule is checked as a pure function only.
- `sound::blocks` (`FixedUpdate`, after `live::advance`): a blocked Training Spirit strike sends one `Cue::Guard`, a hit from behind a raised guard sends none, and a Just Guard inside one 200 ms frame still reaches `encounter` through the latch.
- `sound::conduct`, `sound::combat_edges`, `sound::playback`: the block tests see one `CombatEnter` on the guard frame, the guard clip and the clip with 2,160 leading silent samples.
- Readers of `Cue::Guard` (`shake`, `vfx`, `trails`, `locomotion::react`): read in source. Solo region blocks now reach the camera shake and the guard spark. No new test.
- `live::assert_replay`: now calls `assert_replay_from`, which the block and slow-frame tests use to replay from their prepared region.

## Performance and coding practice

- The systems read `Fighter` and `FighterView` by reference, keep one bool resource and two `Local` values, and allocate nothing per frame by inspection. `EncounterAudio` is written only when it changes. No timing or allocation measurement was taken.
- Neither system queues an intent or writes the journal, input, random state or a save.

## Limitations

- CPU only. No GPU run, no audio device and no person listened or played.
- The stagger needs a waking strike that touches nothing. A waking strike that lands starts combat music itself, so the later block plays no entry.
- Online music starts from damage, poise, guard break or stagger. A Just Guard with no chip damage as first contact starts none, and online blocks send no `Cue::Guard`. Not run against a server, so the online re-baseline on a region, world or character change has no test.
- The region test swaps journals between two regions. It does not walk a crossing.
- A save resumed during blocking hitstop plays no guard sound.
- A blocked strike whose hitstop starts and ends inside one render frame still sends `Cue::Guard` from the fixed tick, but camera and effects readers were not checked for that case.
- The architecture map matches calls by name and credits `sound::blocks` to `facade::blocks`, so the map has no schedule row for the `FixedUpdate` system.
