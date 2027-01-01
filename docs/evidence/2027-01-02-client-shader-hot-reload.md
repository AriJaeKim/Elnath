# Reload shader edits in an open client window

- Date: 2027-01-02 JST
- Tested commit: e2b1e803c72ece1cab56b22b5acca9c88561bc44
- Base: `main` at 613aa91fa61c4e66a5c07320eeaf7db57878cdbd
- Host: Windows 11, CPU only, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`, rustc 1.101.0

## What the tests cover

| Requirement | Test in `shaders::tests` |
|---|---|
| The table lists all 15 files, with 10 unique handles and labels | `table_covers_every_shader_file_once` |
| Files on disk join to exactly the embedded text | `files_on_disk_join_to_the_embedded_source` |
| `fade.wgsl` has 7 dependents and `mist.wgsl` has 6, by name | `shared_files_map_to_exactly_their_shaders` |
| An edit to any of the 15 files replaces only its dependents, under the same handle and label. Unchanged text replaces nothing | `an_edit_replaces_only_its_dependents_in_place` |
| A syntax error keeps the last good shader, and the next good edit applies | `a_syntax_error_keeps_the_last_good_shader_until_it_is_fixed` |
| Default builds and captures register no live source | `default_builds_and_captures_register_no_live_source` |
| Real saves reach the stored shaders, in place and by rename (`shader-watch` only) | `disk::saved_files_reach_the_stored_shaders` |

The last test runs Bevy's asset server and file watcher on a temporary copy of the folder. It has no window or GPU.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass, exit 0 | | |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | | |
| `cargo clippy --locked -p elnath_client --features shader-watch --all-targets -- -D warnings` | pass, exit 0 | | |
| `cargo test --locked -p elnath_client --bin elnath_client shaders:: -- --test-threads=2` | 6 | 0 | 0 |
| `cargo test --locked -p elnath_client --features shader-watch --bin elnath_client shaders:: -- --test-threads=2` | 7 | 0 | 0 |
| The same with `shaders::tests::disk`, 5 more runs | 1 each | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=2` | 1,641 | 0 | 11 ignored |
| `python -I -B tools/audit_shaders.py --strict` | 15 shaders, 0 errors, 0 warnings | | |
| `python -I -B -m unittest discover -s tools -p test_dev_fast.py` | 20 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `git diff --check` against the base | pass, exit 0 | | |

## Callers checked

- `masonry`, `silk`, `paint`, `fade`, `room`, `impostor`, `cone` and `water` register through `shaders::insert`. `secondary/render.rs` uses `shaders::SILK`.
- `main` calls `shaders::watch` before `DefaultPlugins` with `output.is_some()` as the capture flag. Smoke, QA, motion, render and inspection runs set `output`.
- `tools/dev_fast.py run` passes the feature for `--shader-watch` and `--dynamic`.

Handles and labels are unchanged. Two shader texts differ from the base without changing code: `elnath_world.wesl` has one more blank line after `forward.wesl`, and a comment in `water.wesl` names the new file. A failed `silk`, `cone` or `water` insert now panics at startup, as the other shaders already did.

## Gates

- **Performance:** default builds do the same inserts at startup and add no system. With `shader-watch`, one system reads asset events each frame and rebuilds only on a changed file. No frame time was measured.
- **Good coding practices:** one table replaces eight separate loaders. No new dependency.

## Limitations

- Nobody edited a shader in a live window, and no GPU run was made. That pipelines rebuild after a save comes from reading Bevy 0.20.1, not from a picture.
- A shader that parses but has a type error is not caught. Its objects disappear until the next good save.
- Saves were checked on Windows only. Bevy ignores the rename event some other systems send, so a save by rename may not reload there.
- F12 photos in a `shader-watch` window show live edits. They are not captures.
- Integration tests were linted, not run. Other crates were not tested.
