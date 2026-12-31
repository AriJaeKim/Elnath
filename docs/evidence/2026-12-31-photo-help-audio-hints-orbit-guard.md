# F1 photo and sound page, audio key hint and arrow orbit guard

- Date: 2026-12-31 JST
- Commit under review: 5256413748989c14801eba4cff88429b6cec239b (rebased from 40f6a0c1f82103b4db802c3977bdbc009ea93341; only `docs/ARCHITECTURE_MAP.md` regenerated)
- Cargo tested commit: 42bc6a869664761f89c520d52ae2e89ae5dab4ab. This change's Rust, Cargo and WGSL patch is the same on both, apart from line offsets. The commit under review sits on a newer base that changes other client Rust files. Cargo has not run on that combination.
- Base: main at 2540fbeb26c20e8389e8d7fda9212690e7da4e43. Cargo ran on base 9921e82acc4575ec7386bd6a2a381ae2d91040a1
- Host: Windows 11 desktop, CPU only, debug build

## Commands

Cargo rows ran at 42bc6a86. The Python rows ran on the rebased tree.

Cargo ran with `CARGO_BUILD_JOBS=2` and `CARGO_INCREMENTAL=0`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass | 0 | 0 |
| `cargo clippy -p elnath_client --tests -- -D warnings` | pass | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client help:: -- --test-threads=2` | 9 | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client live:: -- --test-threads=2` | 158 | 0 | 1 ignored |
| `cargo test -p elnath_client --bin elnath_client hud:: -- --test-threads=2` | 29 | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client framing:: -- --test-threads=2` | 37 | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client -- --test-threads=2` | 1479 | 0 | 10 ignored |
| `python -I -B tools/generate_architecture_map.py --check` | pass | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, 60 assets, 898 crates, 0 errors | 0 | 0 |
| `python -E -P -B -m unittest discover -s tools -p "test_*.py"` (3.14) | 503 | 0 | 0 |

The `-I` form of the unittest command does not exit 0 on this host, because `-I` hides the user site-packages that holds Pillow for 3.14. With `-I` on 3.14, 499 tests pass and `test_textures` fails to import. Its 4 tests pass with `-I` on a bundled 3.12 that has Pillow. A full `-I` run on that 3.12 ran 503 tests with 1 failure, `test_build_hygiene.PostBuild.test_failed_spawn_retries`, which passes on 3.14 and is in a file this change does not touch.

## Callers checked

- F1 → `help::toggle`: controls, then photo mode and sound, then closed. Both locales, solo and connected, keyboard and controller. `the_second_page_names_the_photo_and_sound_keys_in_both_locales` pairs every key with its message.
- Listed keys compared by reading the handlers: `framing::pose` (`F10`, `,` `.`, Page Up/Down, Home/End, `-` `=`, `[` `]`, Backspace), `photo_export::shoot` (`F12`, saves only with `--photo`) and `sound::toggle` (`M`, `F2`–`F5`, Delete, Insert).
- `live::sample`: `arrows_orbit_the_chase_camera_only_while_play_owns_the_keys` holds the arrows with the Focus, Plots, Forge and Civics (`B`) panels, Photo Mode and the customizer open, then after each closes. Tick count, digest and replay match a run that never opened them.
- Controls strip and both card pages: `the_open_help_card_stays_clear_of_a_crowded_hud` and `longest_labels_stay_clear_of_their_neighbours`.

## Limitations

- Photo mode hides all UI roots, including the F1 card, so read the photo key list before entering Photo mode. This behavior predates this change.
- No GPU or Vulkan run, no window, no human playtest and no physical controller or audio device.
- The new `ja-JP` romaji has not been reviewed by a Japanese speaker.
- No test compares the card's key list with the input code.
- The photo camera keys have no controller binding.
