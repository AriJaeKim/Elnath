# A paper theatre on the study shelf

- Date: 2026-12-31 JST
- Commit 1: 92fe7496b0c6803e1128731ae505266d834acfe8 (rebased onto `88993950` from tested commit `ad23e230d299bf2158ba30172b271fd92c779f91` with regenerated `docs/ARCHITECTURE_MAP.md`; `3d49ee21..88993950` changed Rust source only in `garden.rs`, `ajian_turn.rs`, `gait_continuity.rs`, and `locomotion.rs` alongside documentation updates, so `room.wesl` and `room.rs` are bit-identical to `ad23e230`)
- Tested commit (Cargo/clippy/fmt, 1,540 `elnath_client` tests at `ad23e230`; `88993950` adds 13 unrelated tests for 1,553 total by source count, with no Cargo rerun at this base): ad23e230d299bf2158ba30172b271fd92c779f91
- Base: main at 889939501fa0e3117b5be67e1d86a2827dfb63b8
- Host: Windows 11, debug build, CPU only, 2 build jobs, no incremental, no debug info

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | none |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | none |
| `cargo test -p elnath_client --bin elnath_client room:: -- --test-threads=2 --nocapture` | 19 | 0 | 0 ignored, 1521 filtered out |
| `cargo test -p elnath_client --bin elnath_client scenery:: -- --test-threads=2` | 19 | 0 | 0 ignored, 1521 filtered out |
| `cargo test -p elnath_client --bin elnath_client fade:: -- --test-threads=2` | 5 | 0 | 0 ignored, 1535 filtered out |
| `cargo test -p elnath_client --bin elnath_client water:: -- --test-threads=2` | 30 | 0 | 0 ignored, 1510 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | none |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | 0 | none |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | none |

## Measured

These come from the Rust mirror of the shader, on the study house's ground-floor box, at 1080p with the game camera's 55 degree vertical view. The camera turns about a point on the front of the house.

Parallax of the front wing against the chair's card. "Across" compares the two sides of the turn and "from centre" compares one side with straight ahead. Both subtract the same wing laid flat on the chair's card, so foreshortening is not counted. "Wing against post" is the raw motion of the wing edge against the chair's left post across the two sides.

| Distance | Turn | Across | From centre | Wing against post |
|---|---|---|---|---|
| 2 m | 15 deg | 4.52 px | 2.29 px | 2.60 px |
| 2 m | 30 deg | 10.22 px | 5.22 px | 5.63 px |
| 4 m | 15 deg | 5.71 px | 2.84 px | 4.52 px |
| 4 m | 30 deg | 12.50 px | 6.14 px | 9.84 px |
| 8 m | 15 deg | 5.68 px | 2.81 px | 5.10 px |
| 8 m | 30 deg | 11.96 px | 5.84 px | 10.75 px |

- Depth: the front wing and arch cover an opaque rear card, and the rear card's chair, inner wing and backdrop cover the rear wall. Above both silhouettes the wall is unchanged.
- Contact: the cards are clipped at y 0.497, the top of the painted shelf, and are opaque down to it. Over 14,490 rays from eye heights of 0.5 to 3.5 m at 2, 4 and 8 m, the widest lit gap under them was 0.25 px.
- Clipping: 68,853 rays with no card hit, no board hit and a rear point outside the bay kept the same colour bits as before. 4,312 rays changed.
- Visibility through the real panes, from 297 eye positions per point: left wing 79, right wing 89, chair 85.

## Callers checked

- `scenery::spawn` hands `RoomMaterial` and the footprint tag to near glass only. `scenery.rs` is unchanged, far facades keep their own material without a tag, and the `scenery::` tests passed.
- `room::window` and `room::register` are unchanged apart from the shader text they load. No uniform or binding was added.
- `room.wesl` `interior` has one caller, `through_glass`, and its Rust mirror gained the same study flag. The leaf tests passed, with the one asserted return line updated.
- `fade::` and `water::` tests read the text of `room.wesl` and passed.

## Limitations

- No GPU run, hidden or visible, no capture, no timing and no human playtest. Colours, edge softness, readability of the chair and the Victorian look are unreviewed.
- The game's own shader build was not run. Outside the repository, the text of `room.wesl` between the uniform and the fragment entry, with the fog binding stubbed, parsed and validated under naga 30.0.2. That covers neither the Bevy imports nor the `@if` entry code, and it is not a test in the repository.
- The visibility count ignores glazing bars, the porch and the street around the house.
- The cards face the front of the room. A view that looks toward the front, or along it, shows no theatre.
- The board underside seen from below the shelf is flat shelf tone. The painted shelf itself has no depth.
- The books' soft lower edge below y 0.497 is left as it was, on the shelf.
