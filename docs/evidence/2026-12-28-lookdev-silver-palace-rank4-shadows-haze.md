# Blue-slate street shadows and one haze curve to the skyline

- Date: 2026-12-28 JST
- Tested commit: f31ddee4b4fdebd1a7fa1a3ec00458ff6a23b3cb
- Base: main at a7e646a05db14d494c5d527f3cd365b2b4588ff3
- Host: Windows 11 Home, Intel Core i7-11370H, CPU only, debug build with one build job

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --lib -- --test-threads=1` | 0 | exit 101: the package has no library target | all, replaced by the next row |
| Every test of `cargo test --locked -p elnath_client --bin elnath_client`, run from the built binary (see below) | 1171 | 0 | 9 marked `#[ignore]`: 2 need Vulkan, 1 needs an audio output, 6 are release timing runs |
| `python -I -B tools/audit_shaders.py --strict` | 12 shaders, exit 0 | 0 errors, 0 warnings | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | 898 crates and 60 assets, exit 0 | 0 | 0 |
| `git diff --check a7e646a05db14d494c5d527f3cd365b2b4588ff3..HEAD` | pass, exit 0 | 0 | 0 |
| naga 30.0.2 parse and validation of `mist.wgsl` + `world.wgsl` with stub bindings, in a scratch crate outside the repository | pass, exit 0 | 0 | 0 |
| Vulkan captures and `--test qa_suite`, `render_qa`, `motion_qa` | 0 | 0 | Skipped (remote host): deferred to the Wave 3 rollup on Ariels-PC with an RTX 2080 Ti |

One serial run of the full suite reached the two-hour command limit of this host before it finished. The run above split the 1180 listed tests into 30 batches of exact names. Four processes ran them, each with `--test-threads=1`, in 1280 s. The passed and ignored counts add up to all 1180.

## Callers checked

- `graded` and `haze` in `world.wgsl` are called by `forward.wesl`, `impostor.wesl` and `masonry.wesl`. All three add lantern light after `graded`. Rust copies of the formulas were tested; the complete shaders were not compiled.
- `mist` in `mist.wgsl` is also used by the characters and the water. Its values are unchanged. `silk.wesl` never calls `graded`, and a test checks that.
- `Air::at` is called by `horizon::match_sky` each time the hour, weather or style changes. `match_sky_skips_steady_state_frames_and_catches_new_materials` runs that system.
- `ExposureRig` drives the camera exposure and the ambient tint. Tests cover eaves, plaza, Studio and back for every hour and weather, and opening the Studio in a Bevy app.

## Results against the goal

- Dusk and night shade on neutral surfaces is at least 1.15 times as blue as it is red in every weather. Lamp pools at least as bright as the shade they fall on stay redder than blue.
- The median near-field luminance at midday is within 3% of the ungraded control.
- Haze never thins with distance. Luminance across 68 m ± 0.1 m changes by less than 0.02. The slope before and after 68 m agrees within 20%.
- The exposure used to stall about 0.00001 EV or more short of its target, because `f32` rounded the last steps to nothing. It now settles exactly. The ambient tint used to jump at the edge of an eave and now eases with the exposure.

## Gates

- Performance: no per-frame allocation was added, and `exposure_hot_path_allocates_zero_heap` passes. The `Air` uniform is still 32 bytes. No texture sample, binding or draw was added. The shader gains one tint per pixel, skipped by day and outside Hybrid, and a short polynomial past 68 m. GPU time was not measured.
- Good coding practices: constants are named with units, and a test compares the Rust copies with the shader source. No dependency, asset, command, save or replay input changed.

## Limitations

- No GPU run was made, hidden or visible, and no person played it. The look of the shadows, haze and skyline is unreviewed.
- Contrast against the haze is not strictly non-increasing for every paint. The haze alone is, and so is the full result on a clear midday in Hybrid. At other hours, weathers and styles the older far light grade can darken paint that already matches the haze. The test allows a rise of up to 0.01 linear luminance between two sample distances.
- The smoother haze past 68 m and the ridge feet change all three styles. Only the blue shade is limited to Hybrid.
- The tint selects surfaces by luminance, not by shadow. Dark paint in sunlight at dusk also cools.
- World haze past 68 m is denser than before, while characters keep their 68 m value.
- Exposure easing is off in captures, so the rollup captures will not show the exposure change.
