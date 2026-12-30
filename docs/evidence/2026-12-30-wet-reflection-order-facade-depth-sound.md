# Wet-window frame order, facade relief, and guard and landing sound

- Date: 2026-12-30 JST
- Tested commit: a7ae36c550734fe4cfea58052d86dcdf4bd0178a
- Base: main at cb81c2a94aacb18838f6d4546389f07df63bfa20
- Host: Windows 11, CPU only, debug test profile, rustc 1.100.1, `CARGO_BUILD_JOBS=4`

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | none |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | none |
| `cargo test --locked -p elnath_client --bin elnath_client atmosphere:: -- --test-threads=2` | 43 | 0 | 0 ignored, 1356 filtered out |
| `cargo test --locked -p elnath_client --bin elnath_client facade:: -- --test-threads=2` | 28 | 0 | 0 ignored, 1371 filtered out |
| `cargo test --locked -p elnath_client --bin elnath_client sound:: -- --test-threads=2` | 34 | 0 | 2 ignored by default, 1363 filtered out |
| `cargo test --locked -p elnath_client --bin elnath_client live:: -- --test-threads=2` | 154 | 0 | 1 ignored by default, 1244 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0), "is current" | 0 | none |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | 0 | none |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 0 errors, 60 assets, 898 crates | 0 | none |
| `git diff --check origin/main` | pass (exit 0) | 0 | none |

## Callers checked

- `RegionPlugin` calls `live::wet_surfaces`. `window_light_is_set_before_the_setts_soak_in_the_same_frame` builds `atmosphere::register` with that function, checks that `illuminate` sorts before `masonry::soak` and that the pair is not reported as ambiguous. It inspects the schedule and does not render a frame.
- `facade::pieces` reaches the game through `Facade::build` and `facade::blocks`. The two new facade tests check the mouth depth, collar normals, sill slope, drip bead and triangle counts: 48 more per chimney pot and 12 more per attic house, near only. The far vertex and batch totals are unchanged (`facade_sign_repairs_leave_the_far_mesh_and_batches_alone`). The largest near house in the budget samples has 10,952 triangles, under the 12,000 cap.
- `sound::synth` builds the `Guard` and `Land` clips that `playback` plays. The two new sound tests check finiteness, peaks, zero endpoints, decay and the separate landing settle on the PCM.

## Limitations

- No GPU run, hidden or visible, no capture and no human playtest. The facade relief has not been seen on screen.
- No listening test. The sound checks are numeric.
- Frame time, RAM and CPU use were not measured.
- Only the four listed test filters ran, not the whole workspace.
