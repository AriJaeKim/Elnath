# Blue-slate street shadows and one haze curve to the skyline

- Date: 2026-12-28 JST
- Tested commit: 97c902526d4ec9ea4b0247b508a8c8353a9f46cb
- Base: main at a7e646a05db14d494c5d527f3cd365b2b4588ff3
- Host: Windows 11 Home, Intel Core i7-11370H, CPU only, debug build with one build job

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client atmosphere:: -- --test-threads=1` | 36 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client horizon:: -- --test-threads=1` | 13 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client scenery:: -- --test-threads=1` | 17 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client exposure:: -- --test-threads=1` | 15 | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | 12 shaders, exit 0 | 0 errors, 0 warnings | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `git diff --check a7e646a05db14d494c5d527f3cd365b2b4588ff3..HEAD` | pass, exit 0 | 0 | 0 |
| naga 30.0.2 parse and validation of `mist.wgsl` + `world.wgsl` with stub bindings, in a scratch crate outside the repository | pass, exit 0 | 0 | 0 |
| Vulkan captures and `--test qa_suite`, `render_qa`, `motion_qa` | 0 | 0 | Skipped (remote host): deferred to the Wave 3 rollup on Windows 11 with an RTX 2080 Ti |

The four test groups add up to 81 passed. They ran at the same time from one built binary, each with one test thread. The naga run read the same `mist.wgsl` and `world.wgsl` as the tested commit.

The full client suite was not repeated on this commit. The previous commit of this slice, f31ddee4b4fdebd1a7fa1a3ec00458ff6a23b3cb, passed 1171 tests with 9 ignored, and passed `python -I -B tools/audit_provenance.py`. No dependency or asset has changed since.

## Callers checked

- `graded` and `haze` in `world.wgsl` are called by `forward.wesl`, `impostor.wesl` and `masonry.wesl`. `forward.wesl` and `masonry.wesl` add lantern light after `graded`. `impostor.wesl` adds none: its tree cards go from `graded` straight to `haze`. Rust copies of the formulas were tested; the complete shaders were not compiled.
- `mist` in `mist.wgsl` is also used by the characters and the water. Its values are unchanged. `silk.wesl` never calls `graded`, and a test checks that.
- `Air::at` is called by `horizon::match_sky` each time the hour, weather or style changes. `match_sky_skips_steady_state_frames_and_catches_new_materials` runs that system.
- `ExposureRig` drives the camera exposure and the ambient tint. Tests cover eaves, plaza, Studio and back for every hour and weather, and opening the Studio in a Bevy app.

## Results against the goal

- Dusk and night shade on neutral surfaces is at least 1.15 times as blue as it is red in every weather. Lamp pools at least as bright as the shade they fall on stay redder than blue.
- The median near-field luminance at midday is within 3% of the ungraded control.
- Haze never thins with distance. Luminance across 68 m ± 0.1 m changes by less than 0.02. The slope before and after 68 m agrees within 20%.
- The exposure used to stall about 0.00001 EV or more short of its target, because `f32` rounded the last steps to nothing. It now settles exactly. The ambient tint used to jump at the edge of an eave and now eases with the exposure.
- Contrast against the haze no longer rises between 8, 24, 60, 68, 128 and 260 m, beyond 0.000001 for rounding. This holds for every hour, weather and style, the sample paints and 21 neutral levels from 0 to 1. The reported case, a neutral 0.5 at a clear dusk in Hybrid, used to rise from 0.00166 at 68 m to 0.01255 at 128 m. It has its own test.
- The far grade now stops dimming a bright surface at the haze. A dark one may move away from the haze by at most 40% of its gap, which the thicker haze closes again.
- The skyline test now includes the rock that already shows at eye level, 15.625% of the ridge colour, on all three ridges and both slope shades. The largest step from any ground between black and white is 0.0877 linear luminance, for white ground at a clear midday. The test limit is 0.09. The earlier limit of 0.05 compared black ground with the ridge foot only.

## Gates

- Performance: no per-frame allocation was added, and `exposure_hot_path_allocates_zero_heap` passes. The `Air` uniform is still 32 bytes. No texture sample, binding or draw was added. The shader gains one tint per pixel, skipped by day and outside Hybrid, a short polynomial past 68 m, and a few dot products and one division for the far grade limit. GPU time was not measured.
- Good coding practices: constants are named with units, and a test compares the Rust copies with the shader source. No dependency, asset, command, save or replay input changed.

## Limitations

- No GPU run was made, hidden or visible, and no person played it. The look of the shadows, haze and skyline is unreviewed.
- Between the sample distances, contrast can still rise slightly while the grade sets in. The test allows 0.0005 linear luminance over 2 m.
- Far surfaces darker than the haze are lighter than before at dusk, at night and under cloud, because the grade dims them less.
- `the_grade_removes_the_glow_the_fog_tint_leaves_at_night` now compares against the same blue shade without the far light. Against the old control without the tint, a model of the formulas puts night water up to about 0.0001 brighter past 68 m. The tint causes this, not the far grade.
- The smoother haze past 68 m and the ridge feet change all three styles. Only the blue shade is limited to Hybrid.
- The tint selects surfaces by luminance, not by shadow. Dark paint in sunlight at dusk also cools.
- World haze past 68 m is denser than before, while characters keep their 68 m value.
- Exposure easing is off in captures, so the rollup captures will not show the exposure change.
