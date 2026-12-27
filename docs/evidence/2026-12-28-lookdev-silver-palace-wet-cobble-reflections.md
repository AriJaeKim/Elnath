# Wet cobble house reflections and masonry mips

- Date: 2026-12-28 JST
- Tested commit: `e2cf92684e28cf273b9a85806471cd05d071e76a` (review fixes on `7ff8a6900483578bb200bccd79ac2d8464ddaa52`)
- Checks finished: 2026-12-27 13:11, host clock
- Base: `origin/main` at `5dad7d1976338dc015f9216a77a65789d111143f`
- Host: Windows, Ariels-PC, unoptimized dev and test profiles

**GPU capture is pending the RTX 2080 Ti rollup pass.** Nobody has seen this change rendered yet.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | — | — |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | — | — |
| `cargo test --locked -p elnath_client --bin elnath_client -- masonry --test-threads=1` | 33 | 0 | 0 ignored, 1094 filtered out |
| `cargo test --locked -p elnath_client --bin elnath_client -- paint --test-threads=1` | 12 | 0 | 0 ignored, 1115 filtered out |
| `python -I -B tools/audit_shaders.py --strict` | 12 shaders (exit 0) | 0 errors, 0 warnings | — |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | — | — |
| `python -I -B tools/audit_provenance.py` | 898 crates, 60 assets (exit 0) | 0 errors | — |
| `git diff --check 5dad7d1976338dc015f9216a77a65789d111143f..HEAD` | pass (exit 0) | — | — |

Four `paint` tests match both filters, so the two runs cover 41 distinct tests.

```text
SUMMARY status=pass shaders=12 loc=3312 bindings=24 textureSample*=17 guards=22 errors=0 warnings=0
```

Two earlier runs failed before the final commit. Clippy rejected a remainder test in a new `paint` test. The new parallel-ray test used a limit of 0.001 across 0.2 mm, below the 0.003 that the feather's steepest slope allows. A separate calculation showed the difference shrinking in step with the gap, so the fade has no jump. The limit now comes from that slope. Neither correction changed runtime code.

Cargo used `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, `RUSTC_WRAPPER=""`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`. Clippy and the tests ran side by side in separate target directories, with an automatic stop above 90% RAM. Peak RAM was 75%. One CPU sample during the builds was 32%; CPU was not logged continuously.

## Review fixes

- **Forge walls:** `blocker_y.z` now holds the world height of the string course, 2.4 m above a forge's base. A reflected hit below it is brick and a hit above it is plaster. All-plaster houses hold a height 1 m below their walls.
- **Silhouettes:** coverage now follows how deep the middle of the ray's path sits inside the side walls and eave. A ray parallel to a wall fades to zero at the wall's edge.
- **Masonry mips:** albedo, normals, occlusion and roughness share one wrapping tent filter with weights 1, 3, 3, 1 on each axis. Each roughness texel uses the same average normal that the normal mip stores. `paint::sheet`, which avatar sheets use, is unchanged.
- **Plaster tint:** `FACADE_PLASTER` is `(0.566, 0.491, 0.358)`, the linear average of `facade::PLASTERS`. A test derives it from the kit.

## Callers checked

- `masonry::register` assembles the stone shader and loads the masonry sheets. For `7ff8a690`, a temporary harness outside the repository assembled that shader with the Bevy 0.20.1 modules. WESL compilation and Naga validation passed for four variants: plain, vertex colours, multisampled with vertex colours, and depth and normal prepass with SSAO and contact shadows. **That compile check was not repeated for the review fixes.** The shader audit and the text comparison with Rust did pass.
- `pack_wall_blockers` supplies the wall boxes. The third lane of `blocker_y` holds the height where brick gives way to plaster. The uniform stays at binding 100 and 592 bytes with the same field offsets.
- `paint::masonry_albedo`, `masonry_normal` and `masonry_orm` build the masonry sheets. `paint::sheet` still builds every other sheet. A test compares its bytes with the original filter for the timber and water sheets.

## Behaviour checked on the CPU mirror

- A camera on the east side sees the plaster house to the west, and a camera on the west side sees the brick forge to the east. The image of the eave moves with the camera and stays within 5 cm of the similar-triangles position.
- On generated forges, hits at 0.1, 1.2 and 2.39 m are brick and hits at 2.41 and 3 m are plaster. Generated cottages are plaster at every tested height.
- Rays parallel to a side wall, or up to 0.1 off parallel, change smoothly from Z 3 to 5 m in 0.1 mm steps, including 3.9999 to 4.0001 m. The eave passes the same check.
- Opposing normals in adjacent 2x2 blocks raise roughness in every mip, along both axes, and match the stored normal to one 8-bit step.
- Removing a wall returns the same view to open sky.
- Dry cobble, steep cobble and six other materials, including plaster, have zero reflection weight.
- Coverage falls smoothly with roughness and distance and reaches zero at roughness 0.38 and 18 m. A sweep across a house shows no line at the corner between two visible walls.
- Output stays finite and between 0 and 1 for a full block of 16 walls, including rays along a wall face. The search allocates nothing.
- Shader constants and formulas are compared with the Rust mirror as text.

## Performance

The search runs only where the reflection weight exceeds 0.001. It makes at most 16 box tests and adds no light loop, texture sample, uniform field, render pass or per-frame CPU work. The masonry mips are built once at startup. No GPU timing was taken.

## Limitations

- Reflected houses are flat wall colours with darkening toward the pavement. They have no windows, doors, roofs, lamps or direct sun.
- Slate shares its albedo texture with the plaza pool, so the pool floor also gets the new distant mips. `water.wesl` is unchanged.
- The feature catalog, systems list and backlog were outside this slice and need their rollup update.
- No image comparison or human playtest yet. The review fixes have not been reviewed again. No dependency, simulation, replay or save change.
