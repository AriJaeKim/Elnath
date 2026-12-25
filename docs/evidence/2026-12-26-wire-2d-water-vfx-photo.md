# Water optics, sakuga VFX and photo mode wired into the client

- Date: 2026-12-26 JST
- Tested commit: 03b5cd32c2fbee42352f0b66ac09c153c08d24dd, the fixes for the first blind review of 157e8160b596a9735e4dcffe759e30d2d3e46377
- Base: main at 05f00b057dc48e1b32fed93da99fa6cd00f29dd7
- Host: Windows 11, CPU only, debug. No GPU or Vulkan run.

## Commands

Cargo ran with `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0` and `CARGO_PROFILE_TEST_DEBUG=0`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0, 0 warnings | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- water:: vfx:: photo_export:: framing:: scenery:: --test-threads=2` | 78 | 0 | 0 ignored, 699 filtered out |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- --test-threads=2`, all 777 tests including the 78 above | 771 | 0 | 6 ignored: 3 timing benchmarks, 2 that need Vulkan and the bundled VRM, 1 that needs an audio output |
| `python -I -B tools/audit_shaders.py --strict` | pass, exit 0, 10 shaders, 0 errors, 0 warnings | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_client/src/water.rs crates/elnath_client/src/vfx.rs crates/elnath_client/src/photo_export.rs` | pass, exit 0, 3 files, 0 findings | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0, 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0, 0 errors | 0 | 0 |
| `git diff --check 05f00b057dc48e1b32fed93da99fa6cd00f29dd7..HEAD` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | fail: map is stale | 0 |

`fmt` and `clippy` ran just before the commit, on the same source that was committed. The rest ran on the commit.

No test in the repository compiles `water.wesl`. A scratch program outside the repository compiled it, joined to `mist.wgsl`, with `wesl` 0.6.0 and validated the result with `naga` 30.0.2, with and without vertex colours: both passed. It stands in short stubs for the Bevy modules the shader imports, so it does not prove the bindings against Bevy's own.

The architecture map is current on the base and stale on this branch. The integrator owns that file, so this slice leaves it for the rollup to regenerate.

## Callers checked

- **Water:** `main.rs` calls `water::register`. `scenery::spawn` gives the plaza pool `WaterOptics` in place of `Paint::WATER`. `soak` copies rain and night from the `Shade` that the atmosphere eases. `the_plaza_pool_wears_water_optics` and `weather_and_hour_reach_every_water_once` cover the pool and the updates.
  - The pool has a dark slate floor under the water, a tiled surround, and brass only as a ring 6 cm wide where it shows. `pool_has_a_dark_slate_floor_and_brass_only_at_the_rim` checks the spawned meshes and materials. `pool_water_hides_most_of_its_floor` checks that opacity seen from straight above is over 0.75 at the 0.83 m centre and at least 0.55 everywhere. Walkable heights are unchanged.
  - Body, foam, reflected sky and snow take the hour and weather from the camera fog, with the formulas of `world.wgsl`, and fade into the near haze of `mist.wgsl`. `foam_and_water_dim_after_dark_without_losing_opacity`, `water_takes_the_hue_of_the_hour_and_the_weather` and `water_fades_into_the_haze_with_distance` check the Rust copy of the maths. `hour_and_haze_match_the_world_shader` compares the shader text. The uniform is still six `vec4` lanes, 96 bytes.
- **VFX:** `main.rs` calls `vfx::register`, except in the `--qa-suite`, motion QA and render QA runs. `emit` reads `sound::Cue` messages and seeds each one from the traveler entity, simulation tick, cue and order. `vfx_pool_never_exceeds_512_and_leaves_replay_unchanged` fills all 512 slots and compares simulation digests with a client that has no particles. Other tests cover the three meshes, the reset on a new region and the seed. `dust_dims_with_the_hour_and_sparks_do_not` runs `emit` at midday and at night.
- **Photo mode:** F10 toggles `PhotoCameraRig.active`, and `Director` places the camera. `photo_mode_leaves_replay_unchanged` compares digests and replays the journal. Other tests cover the lens, the hidden HUD and the character editor taking the camera back.
- **Photo export:** F12 in photo mode writes to the file named with `--photo <file.png>` and nowhere else. `exported_png_contains_no_text_chunks` presses both keys, feeds in a captured image, and checks the chunk types, the pixels and that a second picture does not replace the first. `photo_takes_one_png_and_no_capture` covers the option.

## Performance pass

CPU time per frame to step the pool, pack it and rewrite the meshes. The base has no caller, so its cost is 0. Measured on 69ad1dfd, before the review fixes, and not measured again. Measured with a temporary benchmark that is not in the commit: 5,000 samples per case, client crate at `opt-level=3`, dependencies in debug.

| Case | p50, µs | p95, µs | Triangles |
|---|---|---|---|
| No particles | 0.80 | 1.00 | 0 drawn |
| 33 sparks, the count a heavy strike spawns | 2.80 | 2.90 | 132 |
| 512 sparks, the cap | 50.30 | 55.20 | 2,048 |
| 512 rings, beyond what any cue sequence is expected to reach | 460.00 | 498.20 | 24,576 |

- At most three extra draws for particles, one per bucket, and none while the pool is empty. The pool floor adds one draw.
- `zero_heap_allocations_during_spawn_step_and_batch_packing` covers `SakugaPool` only: spawning, stepping and packing. The frame as a whole is not allocation-free, because Bevy's mesh extraction clones each updated CPU mesh into the render world.
- The bucket meshes start with room for all 512 sparks or dust quads, or for 64 shock rings. `sheets_have_room_for_a_full_pool_and_64_rings` counts 0 allocations while rewriting them at that size. More than 64 rings at once would grow the ring mesh.
- Water materials are written only when the weather or hour makes them stale.
- GPU p50 / p95 at 1080p: not measured.

## Good coding practices pass

- No new dependency, asset or shader file. The slice wires modules already on main. `water.wesl` now has `mist.wgsl` joined to it, and repeats the short `hour` and `slate` functions of `world.wgsl`, because the two files define the same helper name.
- Presentation only reads the simulation. It writes nothing to the journal.
- The file-wide `dead_code` expectations are gone from `water.rs`, `vfx.rs` and `photo_export.rs`. Reference formulas used only by tests are compiled only for tests. The composition guides in `framing.rs` keep a narrow expectation because nothing draws them yet.
- `--photo` accepts one new `.png` path, refuses an existing file and cannot be combined with a capture. The log never prints the path.
- Independent review: the first blind review found one P1, one P2 and several P3s, fixed in the tested commit. Review of the fixed head: not done yet.

## Limitations

- CPU-only verification. No GPU or Vulkan run, hidden or visible, and nobody has played it. The look of the water, the particles and a real F12 picture is unproven.
- Water snow stays 0. Neither the weather nor the clock has a snow state.
- Water fades with the near haze only, which stops growing at 68 m. It does not get the far haze or the grading of terrain.
- Shock rings are translucent rings, not screen distortion. Like sparks, they do not dim at night.
- Cues carry no position, so every effect sits at the traveler.
- Hit-stop is counted in frames and freezes particles only.
- No client setting feeds the camera rig's reduced-motion option.
- Composition guides are not drawn.
- The PNG is encoded on the main thread, so a picture may cause a hitch. Windows over 4096 px on a side are refused. One launch can save one picture.
- Arrow keys pressed in photo mode still turn the gameplay camera behind it, which also sets the walking direction. The fix belongs in `live.rs`, outside this slice.
- `help.rs`, also outside this slice, does not list F10, F12, the photo keys or `--photo`.
