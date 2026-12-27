# Wet cobble house reflections and masonry mips

- Date: 2026-12-28 JST
- Tested commit: `7ff8a6900483578bb200bccd79ac2d8464ddaa52`
- Base: `origin/main` at `5dad7d1976338dc015f9216a77a65789d111143f`
- Host: Windows, DESKTOP-5PR6M9A, unoptimized dev and test profiles

**GPU capture is pending the RTX 2080 Ti rollup pass.** Nobody has seen this change rendered yet.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | — | — |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | — | — |
| `cargo test --locked -p elnath_client --bin elnath_client -- masonry --test-threads=1` | 29 | 0 | 0 ignored, 1094 filtered out |
| `cargo test --locked -p elnath_client --bin elnath_client -- paint --test-threads=1` | 10 | 0 | 0 ignored, 1113 filtered out |
| `python -I -B tools/audit_shaders.py --strict` | 12 shaders (exit 0) | 0 errors, 0 warnings | — |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | — | — |
| `python -I -B tools/audit_provenance.py` | 898 crates, 60 assets (exit 0) | 0 errors | — |
| `git diff --check 5dad7d1976338dc015f9216a77a65789d111143f..HEAD` | pass (exit 0) | — | — |

Two `paint` tests match both filters, so the two runs cover 37 distinct tests.

```text
SUMMARY status=pass shaders=12 loc=3305 bindings=24 textureSample*=17 guards=22 errors=0 warnings=0
```

A first run before the commit failed one new test, `only_masonry_albedo_mips_average_light`. The test expected the shared sheet filter to average exact 2x2 blocks, but that filter also reads neighbouring texels. The test was corrected and the mip code did not change.

Cargo used `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`. Clippy and the tests ran side by side in separate target directories. RAM samples were 43% to 51%. CPU samples were 40%, 100% and 66%, so one sample passed the 90% limit while other work shared the host.

## Callers checked

- `masonry::register` assembles the stone shader and loads the masonry sheets. A temporary harness outside the repository assembled that shader with the Bevy 0.20.1 modules. WESL compilation and Naga validation passed for four variants: plain, vertex colours, multisampled with vertex colours, and depth and normal prepass with SSAO and contact shadows.
- `pack_wall_blockers` supplies the wall boxes. The spare third lane of `blocker_y` now holds 1 for a brick forge and 0 for plaster. The uniform stays at binding 100 and 592 bytes with the same field offsets.
- `paint::sheet` still builds every other sheet, including the masonry normal maps. A test compares its bytes with the original filter for the timber and water sheets.

## Behaviour checked on the CPU mirror

- A camera on the east side sees the plaster house to the west, and a camera on the west side sees the brick forge to the east. The image of the eave moves with the camera and stays within 5 cm of the similar-triangles position.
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
- No image comparison, human playtest or independent review yet. No dependency, simulation, replay or save change.
