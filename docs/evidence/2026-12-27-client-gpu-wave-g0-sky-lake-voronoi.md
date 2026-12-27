# Sky ridges, lake rain and plaza caustics

27 December 2026 JST. Tested code `543817fbf4fdab660217ac5d7e3e4a551a8fae9f` on `a3c699892059f8d1a618b045c48b0a0029797896`.

## Rendering work

| Path | Before | After |
| --- | --- | --- |
| Sky dome | 18 ridge `wash` calls per fragment | 5 per active layer, zero at ray Y ≥ 0.403. Clouds still run first. |
| Lake | Two ring layers per water fragment | Zero layers when dry or at least 16 m away. The texture fetch, reflection and lights stay outside the guard. |
| Plaza pool | Nine square roots per Voronoi layer | Two per layer, four across both. The minimum clamp precedes each root and the subtraction stays linear. |

These are source counts. At 250,000 upper-sky fragments the branch skips 4.5 million ridge calls, 3.75 million distinct after accounting for repeated samples. Compiler reuse, branch divergence and actual frame coverage affect GPU cost.

## CPU parity

- The ridge fade ends at or below `0.402 - 0.082 * layer`. The three cutoffs add 0.001. Across 1,024 azimuths, three layers and four boundaries, each tested at and one f32 step either side, all 36,864 sets of blend weights matched. The slope check also covers reuse of the base wash.
- All 54 clear, rain and storm cases matched the original tilt, normal and reflection direction. Distances include 1, 7, 11.5, 15.99, 16 and 64 metres and the adjacent f32 values on each side.
- The squared-distance mirror matched the original `voronoi_edge` result bit for bit in 10,000 cells, including feature points, seams and interiors. Maximum difference was 0 f32 ULP.

## Verification

Cargo ran with `CARGO_BUILD_JOBS=1`, `RUSTC_WRAPPER=""`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`. The focused tests started at 65.21% RAM and 62% CPU. Clippy started at 62.25% RAM and 46% CPU and peaked at 76.30% sampled RAM.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | Pass |
| `cargo test -p elnath_client --bin elnath_client -- water world forward shader paint::tests` | 49 passed, 0 failed, 0 ignored, 981 filtered out |
| `python -I -B tools/audit_shaders.py --strict` | 11 passed, 0 errors, 0 warnings |
| `python -I -B tools/audit_provenance.py` | 60 assets, 898 crates, 0 errors |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `git diff --check` and `git diff --check HEAD^ HEAD` | Pass |

A separate local Naga 30.0.2 check parsed and validated the changed WGSL functions with all validation flags. The isolated fragment used a varying distance, the lake texture sample and simplified bindings. It did not link the full Bevy material.

GPU timing, the project index refresh and independent blind review are deferred to rollup. No GPU capture or human visual comparison ran here. The CPU tests check arithmetic and source wiring only.

## Strict shader audit

```text
PASS crates/elnath_client/src/cone.wesl (loc=144, bindings=1, textureSample*=0, @if=1 [DEPTH_PREPASS])
PASS crates/elnath_client/src/forward.wesl (loc=131, bindings=3, textureSample*=2, @if=5 [CONTACT_SHADOWS, DEPTH_PREPASS, SCREEN_SPACE_AMBIENT_OCCLUSION, VERTEX_COLORS, VERTEX_UVS_A])
PASS crates/elnath_client/src/gleam.wgsl (loc=197, bindings=0, textureSample*=0, @if=2 [CONTACT_SHADOWS, DEPTH_PREPASS])
PASS crates/elnath_client/src/impostor.wesl (loc=148, bindings=4, textureSample*=4, @if=0 [-])
PASS crates/elnath_client/src/lantern.wgsl (loc=17, bindings=0, textureSample*=0, @if=0 [-])
PASS crates/elnath_client/src/mask.wesl (loc=38, bindings=2, textureSample*=1, @if=5 [MAY_DISCARD, NORMAL_PREPASS, PREPASS_FRAGMENT, UNCLIPPED_DEPTH_ORTHO_EMULATION, VERTEX_UVS_A])
PASS crates/elnath_client/src/masonry.wesl (loc=381, bindings=1, textureSample*=1, @if=4 [CONTACT_SHADOWS, DEPTH_PREPASS, VERTEX_TANGENTS, VERTEX_UVS_A])
PASS crates/elnath_client/src/mist.wgsl (loc=9, bindings=0, textureSample*=0, @if=0 [-])
PASS crates/elnath_client/src/silk.wesl (loc=1406, bindings=9, textureSample*=8, @if=17 [CONTACT_SHADOWS, DEPTH_PREPASS, HULL_NORMALS, MORPH_TARGETS, NORMAL_PREPASS, NORMAL_PREPASS_OR_DEFERRED_PREPASS, PREPASS_FRAGMENT, PREPASS_PIPELINE, REGIONAL, REGIONAL_QA, SCREEN_SPACE_AMBIENT_OCCLUSION, SKINNED, SOFT_TISSUE, UNCLIPPED_DEPTH_ORTHO_EMULATION, VERTEX_COLORS, VERTEX_NORMALS, VERTEX_UVS_A])
PASS crates/elnath_client/src/water.wesl (loc=357, bindings=3, textureSample*=1, @if=2 [VERTEX_COLORS, VERTEX_UVS_A])
PASS crates/elnath_client/src/world.wgsl (loc=153, bindings=0, textureSample*=0, @if=0 [-])
SUMMARY status=pass shaders=11 loc=2981 bindings=23 textureSample*=17 guards=19 errors=0 warnings=0
```
