# Cobble NE-diagonal seam, lamp refusals, ring window and style-gated nocturne

- Date: 2026-12-31 JST
- Commit 1: ad75ecb12049d913ebda244ea5b65ad45e869eec
- Base: main at 1cd9a96927bdd4d3cfda53ed0d3d02c5ebbf2a81
- Host: Windows 11, CPU only, debug

## Commands

All rows ran at Commit 1.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | none |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | none |
| `cargo test -p elnath_client --bin elnath_client masonry:: -- --test-threads=2` | 40 | 0 | 0 ignored, 1518 filtered out |
| `cargo test -p elnath_client --bin elnath_client water:: -- --test-threads=2` | 30 | 0 | 0 ignored, 1528 filtered out |
| `cargo test -p elnath_client --bin elnath_client paint:: -- --test-threads=2` | 16 | 0 | 0 ignored, 1542 filtered out |
| `python -I -B tools/audit_shaders.py --strict` (`masonry.wesl`, `gleam.wgsl`, `fade_prepass.wesl`) | 3 shaders, 0 warnings (exit 0) | 0 errors | none |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | none |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings (exit 0) | 0 | none |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | none |

Cargo ran with `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_TEST_DEBUG=0`. The full `elnath_client` suite was not run.

## Callers checked

- `masonry::soak`, scheduled by `live::wet_surfaces`, now reads the optional `RenderStyleMode`.
- `masonry::refresh`, called by `masonry::soak` and by `horizon::match_sky`. The `match_sky` call was updated for the predicate signature.
- `detect_plaza`, called by `masonry::soak`. The dropped `plaza.z` value has no remaining shader reader.
- `gleam.wgsl` is concatenated into both the masonry and paint shaders. `lamp_eval` serves the masonry lamp loop and `lamplight`.
- `rings` serves the masonry puddles and `forward.wesl:147` (`Paint::WATER` lakes, spawned by `horizon.rs`). The `water.rs::lake_rings` CPU mirror now includes the window and the clock wrap.

## Limitations

- No GPU run. The changed shaders were not compiled by a GPU or a standalone shader compiler. Shader behavior is covered by CPU mirrors, source-text assertions and the shader audit.
- No screenshot capture, frame timing or human review.
- The seam fix compares screen-space derivatives per pixel quad. A quad where only the bottom-right pixel crosses the wrap is not detected.
- The depth and normal prepass still samples the cobble with unaligned coordinates.
- The clock wrap is a safeguard. Bevy's `globals.time` already wraps at 3600 s.
