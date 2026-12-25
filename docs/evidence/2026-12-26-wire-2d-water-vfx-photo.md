# Water optics, sakuga VFX and photo mode wired into the client

- Date: 2026-12-26 JST
- Tested commit: 69ad1dfd11f6e08a76f937ea41212cd6e766a7d1
- Base: main at 05f00b057dc48e1b32fed93da99fa6cd00f29dd7
- Host: Windows 11, CPU only, debug. No GPU or Vulkan run.

## Commands

Cargo ran with `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0` and `CARGO_PROFILE_TEST_DEBUG=0`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0, 0 warnings | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- water:: vfx:: photo_export:: framing:: scenery:: --test-threads=4` | 70 | 0 | 0 ignored, 699 filtered out |
| The other 699 `elnath_client` bin tests, in three parallel runs of the built test binary | 693 | 0 | 6 ignored: 3 timing benchmarks, 2 that need Vulkan and the bundled VRM, 1 that needs an audio output |
| `python -I -B tools/audit_shaders.py --strict` | pass, exit 0, 10 shaders, 0 errors, 0 warnings | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_client/src/water.rs crates/elnath_client/src/vfx.rs crates/elnath_client/src/photo_export.rs` | pass, exit 0, 3 files, 0 findings | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0, 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0, 0 errors | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | fail: map is stale | 0 |

The other 699 tests ran just before the commit, on the same source that was committed. The rest ran on the commit, except the architecture map check, which also ran just before it.

The architecture map is current on the base and stale on this branch. The integrator owns that file, so this slice leaves it for the rollup to regenerate.

## Callers checked

- **Water:** `main.rs` calls `water::register`. `scenery::spawn` gives the plaza pool `WaterOptics` in place of `Paint::WATER`. `soak` copies rain and night from the `Shade` that the atmosphere eases. `the_plaza_pool_wears_water_optics` and `weather_and_hour_reach_every_water_once` cover the pool and the updates.
- **VFX:** `main.rs` calls `vfx::register`, except in the `--qa-suite`, motion QA and render QA runs. `emit` reads `sound::Cue` messages and seeds each one from the traveler entity, simulation tick, cue and order. `vfx_pool_never_exceeds_512_and_leaves_replay_unchanged` fills all 512 slots and compares simulation digests with a client that has no particles. Other tests cover the three meshes, the reset on a new region and the seed.
- **Photo mode:** F10 toggles `PhotoCameraRig.active`, and `Director` places the camera. `photo_mode_leaves_replay_unchanged` compares digests and replays the journal. Other tests cover the lens, the hidden HUD and the character editor taking the camera back.
- **Photo export:** F12 in photo mode writes to the file named with `--photo <file.png>` and nowhere else. `exported_png_contains_no_text_chunks` presses both keys, feeds in a captured image, and checks the chunk types, the pixels and that a second picture does not replace the first. `photo_takes_one_png_and_no_capture` covers the option.

## Performance pass

CPU time per frame to step the pool, pack it and rewrite the meshes. The base has no caller, so its cost is 0. Measured with a temporary benchmark that is not in the commit: 5,000 samples per case, client crate at `opt-level=3`, dependencies in debug.

| Case | p50, µs | p95, µs | Triangles |
|---|---|---|---|
| No particles | 0.80 | 1.00 | 0 drawn |
| 33 sparks, the count a heavy strike spawns | 2.80 | 2.90 | 132 |
| 512 sparks, the cap | 50.30 | 55.20 | 2,048 |
| 512 rings, beyond what any cue sequence is expected to reach | 460.00 | 498.20 | 24,576 |

- At most three extra draws, one per bucket, and none while the pool is empty.
- `zero_heap_allocations_during_spawn_step_and_batch_packing` covers the pool. The mesh rewrite reuses its buffers once they have grown, by reading; no allocation counter covers it.
- Water materials are written only when the weather or hour makes them stale.
- GPU p50 / p95 at 1080p: not measured.

## Good coding practices pass

- No new dependency, asset or shader. The slice wires modules already on main.
- Presentation only reads the simulation. It writes nothing to the journal.
- The file-wide `dead_code` expectations are gone from `water.rs`, `vfx.rs` and `photo_export.rs`. Reference formulas used only by tests are compiled only for tests. The composition guides in `framing.rs` keep a narrow expectation because nothing draws them yet.
- `--photo` accepts one new `.png` path, refuses an existing file and cannot be combined with a capture. The log never prints the path.
- Independent review of the exact head: not done yet.

## Limitations

- CPU-only verification. No GPU or Vulkan run, hidden or visible, and nobody has played it. The look of the water, the particles and a real F12 picture is unproven.
- Water snow stays 0. Neither the weather nor the clock has a snow state.
- Shock rings are translucent rings, not screen distortion.
- Cues carry no position, so every effect sits at the traveler.
- Hit-stop is counted in frames and freezes particles only.
- No client setting feeds the camera rig's reduced-motion option.
- Composition guides are not drawn.
- The PNG is encoded on the main thread, so a picture may cause a hitch. Windows over 4096 px on a side are refused. One launch can save one picture.
- Arrow keys pressed in photo mode still turn the gameplay camera behind it, which also sets the walking direction. The fix belongs in `live.rs`, outside this slice.
- `help.rs`, also outside this slice, does not list F10, F12, the photo keys or `--photo`.
