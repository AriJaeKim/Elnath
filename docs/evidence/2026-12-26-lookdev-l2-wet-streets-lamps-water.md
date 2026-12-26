# Wet streets, gaslamps and pool refraction

- Date: 2026-12-26 JST
- Tested commit: `75282b30abedb8ef67a9c199a7568bd39b7ec94f`
- Base: `origin/main` at `be88d90c11d812576fbecb6cf4a1f5418fc76b0a`
- Host: Windows, AMD Ryzen 7 7800X3D, unoptimized CPU checks

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | — | — |
| `cargo clippy --locked -j 2 -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | — | — |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- masonry:: atmosphere:: cone:: water:: scenery::` | 84 | 0 | 0 ignored, 799 filtered by module |
| `python -I -B tools/audit_shaders.py --strict` | 11 shaders | 0 errors, 0 warnings | — |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 findings | — |
| `git diff --check` and `git diff --check be88d90c..HEAD` | both exit 0 | — | — |
| `python -I -B tools/audit_provenance.py` | 898 crates, 58 assets | 0 errors | — |
| `python -I -B tools/generate_architecture_map.py --check` | — | stale map (exit 1) | Refresh all four indexes in the rollup |

Cargo ran with an explicit empty `RUSTC_WRAPPER`, two jobs, incremental compilation off and dev/test debug info disabled. An early Clippy attempt used the configured wrapper because the shell removed the empty variable. It was stopped. The verified commands passed an explicit empty value to the process. Resource guards interrupted earlier builds, including one system RAM sample at 80.8%. The final Clippy and test runs peaked at 63.2% and 68.1% respectively. The first completed test run had one failure from exact equality of projected UVs at 1.7599999 and 1.76 metres. The final mesh check allows one micrometre of projection error.

## Callers checked

- `Stuff::tinted` and `masonry.wesl` use the aligned UV0, material transform and view mip bias for ORM red. The puddle, ripple and roughness checks vary screen occlusion independently. Combined occlusion still affects illumination.
- `scenery::sky` supplies the shadow-mapped sun. The masonry fragment feeds `gleam.wgsl::touching` into Bevy 0.20.1's directional shadow factor before PBR lighting. Tests cover zero sunlight, blocked and visible lamps, and the existing wall visibility path.
- `attach_missing_cones → illuminate → glow` initializes late street lights at 4,300 lm at dusk and 5,375 lm at night. Equivalent uniforms share a handle. Hidden cones park at zero and read current rain on reactivation. Tests check handle separation when intensities diverge, unchanged material ticks during hidden rain, and zero settled glow allocations.
- `scenery::spawn → garden::pool → clad → WaterOptics` supplies local floor coordinates and authored depth. The shader samples the existing slate albedo with the difference between rippled and flat refracted rays. Offset is limited to 6 cm or half the optical depth, whichever is smaller. Tests cover flat water, grazing views, the 8 cm foam band, night luminance below 35% of noon, distance haze and the 96-byte uniform.

## Performance

A temporary CPU test ran the base and revised `glow` systems separately in `pool_app` with two hidden lights. After two warm-up updates it advanced rain from 1/60 to 1 over 60 updates, comparing material values by asset ID after each update. The base used two handles and changed 120 uniforms (5,760 bytes at 48 bytes each). L2 used one handle and changed none (0 bytes). This measures changed CPU payload. GPU transfer and frame time remain unmeasured. The probe passed once and was removed before the verified run.

## Limitations

CPU tests and static shader lint only. No GPU compilation, capture, 1080p timing or human playtest. Refraction samples the authored slate sheet only. No new dependencies, simulation state or journal inputs. Index refresh and independent review remain open before rollup.
