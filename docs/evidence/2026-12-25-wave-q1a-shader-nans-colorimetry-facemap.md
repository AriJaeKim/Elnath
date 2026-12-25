# Wave Q1-A: Shader NaNs, Colorimetry & Face-Map Wiring (P26, P60, P62, P73, P93, P94)

- Date: 2026-12-25 JST
- Tested commit: `cbe1555f1bdcdcfe5b1ff0415ff4a9b1f57b3c41` (supersedes `b39b1c24a079bbc54ae919bf2353b62774326e6e`)
- Base: `origin/main` at `acd33f1cece91f6e0cc7289a260c585a3d8c2a61`
- Host: Windows 11 x86_64 workstation, CPU-only unoptimized test profile (`CARGO_BUILD_JOBS=4`, `CARGO_PROFILE_DEV_DEBUG=0`, `--test-threads=4`)

## Summary of Changes

1. **WGSL/WESL NaN Hazard Fixes (`silk.wesl`, `gleam.wgsl`, `masonry.wesl`, `impostor.wesl`, `world.wgsl`):**
   - Added `safe_normalize` / `safe_normalize2` (`max(dot(v, v), 1e-10)` + `select`) in `world.wgsl` (shared by `gleam.wgsl`, `masonry.wesl`, `impostor.wesl`, `world.wgsl`) and `safe_normalize` in `silk.wesl`.
   - Guarded every zero-length `normalize()`, negative `pow()`/`sqrt()`, `pow(0.0, 0.0)`, degenerate `atan2(0.0, 0.0)` (`cobble_sector_turn`), and division-by-zero hazard (`impostor.wesl::frame_uv` parallel ray `dot(ray, d)` and `radius`, `silk.wesl::portrait` mouth `width`/`height`, `calm`, `sun_specular`, `room`, `hull_push_direction`, `TIGHTS` denier coverage, `gleam.wgsl::lamp_eval` `alpha`).
   - Preserved Rollup N's `masonry.wesl` wet-cobble gleam (`lamp_rough = max(rough * rough, 0.012)`, `wet_sheen = max(puddle, 0.70 * film * level * masonry.pooling)`) and `silk.wesl` `surface_crease` / `hull_push_direction` intact.
2. **Static Shader Audit Tool (`tools/audit_shaders.py`, `tools/test_audit_shaders.py`):**
   - Extended `tools/audit_shaders.py` with `math-domain-hazard` (unguarded `pow(`, `acos(`, `asin(`, `sqrt(` and `pow(0, <=0)` with local lexical bound tracking) and `binding-uniform-consistency` (incomplete `@group`/`@binding` pairs, negative slots, handle vs. buffer address-space mismatches, and non-host-shareable `bool`/`atomic`/`ptr` or unsized `array<T>` types in `var<uniform>` declarations and structs).
   - Fixed blind-review findings in `tools/audit_shaders.py`: required both operands of `min(a, b)` to be provably nonnegative before proving `min(a, b) >= 0.0` (blocking `min(abs(x), -2.0)` and `min(-2.0, abs(x))`); applied non-host-shareable validation directly to non-struct `var<uniform>` types (rejecting `var<uniform> data: bool`, `vec4<bool>`, `array<bool, 4>`, `atomic<u32>`, and `array<BadStruct, N>`); recognized multiplication of provably nonnegative factors (`max(0.0, x) * 2.0`) as nonnegative via top-level multiplicative splitting.
   - Added `--self-test` and `test_audit_shaders.py` regression tests covering all rule classes and fixes alongside all 9 repository shaders.
3. **Gaslamp Colorimetry Clamp (`gleam.wgsl`, `masonry.wesl`):**
   - Replaced channel-wise `min(..., vec3<f32>(GLEAM_LIMIT))` (which hue-shifted high-intensity warm amber gaslight toward lemon-yellow) with `clamp_gleam()` using an overflow-safe smooth C1 max-channel compression knee (`GLEAM_KNEE + headroom * (excess / (headroom + excess))` and `(clean / max(peak, 1e-5)) * compressed`, approaching `GLEAM_LIMIT = 7.5`) preserving exact `R:G:B` hue ratios across all finite intensities up to `f32::MAX`.
4. **METAL Anisotropy Preservation (`silk.wesl`, `silk.rs`):**
   - Preserved `METAL` brushed `anisotropic_sheen` (`metal_aniso`) and subtle brushed diffuse grain in `silk.wesl`'s `semi_pbr` (`Hybrid`/`Endfield`) branch instead of overwriting `accent` with isotropic GGX specular, keeping `Silk` uniform layout strictly `192 B`.
5. **Face-Map `B`/`A` Channels & Custom `IRIS` Blink Handling (`silk.rs`, `silk.wesl`):**
   - Gated `yura_face_sdf.png` auxiliary `B` (bilateral cheek/nose blush warmth + scatter) and `A` (bilateral brow/chin/fringe warm occlusion) channels on explicit bit flag `SWEEP_FACE_AUX_BA` (`2u`) packed inside existing `Silk.has_sweep` (`SWEEP_PRESENT = 1u`, keeping `Silk` uniform size strictly `192 B`). `silk::dress` sets `SWEEP_FACE_AUX_BA` only for shipped Yura (`CustomAvatar` + `avatar::Shipped`) RGBA8 face maps carrying an authored non-opaque alpha mask, so generic/external RGB face maps (e.g. `(0.5, 0.5, 1.0, 1.0)`) apply zero blush and zero auxiliary occlusion.
   - Attached `Portrait(root)` to custom `IRIS` and `SCLERA` parts in `silk::dress` and forwarded sanitized `blink` / `blinkLeft` / `blinkRight` / `happy` / `relaxed` weights in `silk::paint_expression` so custom irises sweep upper-lid shadow downward and attenuate corneal highlights to `0.0` at full blink closure.
   - Removed all 5 pre-existing runtime `.unwrap()` / `.expect()` calls in `silk.rs` and `scenery.rs` for zero hot-path lint findings.
6. **Oklab Rain-Chroma Preservation (`scenery.rs`):**
   - Replaced linear RGB overcast lerps toward opposite-hue blue-gray in `scenery::palette()` with Oklab-aware chroma-retaining overcast scaling (`linear_srgb_to_oklab` / `oklab_to_linear_srgb` / `oklab_overcast_target`), eliminating the ~75% Dusk/Dawn rain chroma collapse while keeping `Clear` bit-for-bit identical (`MIDDAY_SUN` exact) and preserving strict per-channel monotonicity and rate bounds across all weather transitions.

## Performance & Good Coding Practices Pass

- **Performance:** Zero steady-state heap allocations added; `Silk` uniform size remains `192 B`; `paint_expression` writes `Assets<Silk>` only when expression weights change; `tools/lint_hotpaths.py --strict` reports `0` findings on `silk.rs` and `scenery.rs`.
- **Good Coding Practices:** Strictly presentation-only (`crates/elnath_client` + `tools/audit_shaders.py`); zero writes to simulation journals, saves, or network state; non-finite input sanitization added on `paint_expression` weights and `Shade.cloud`; all constants named and bounded.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=4` | 696 | 0 | 6 ignored (opt-in timing/GPU/capture tests) |
| `python -I -B tools/audit_shaders.py --strict` | pass (9 shaders, 0 errors, 0 warnings) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --self-test` | pass (exit 0) | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_audit_shaders.py"` | 27 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_generate_yura_face_maps.py"` | 9 | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_client/src/silk.rs` | pass (0 findings) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (0 findings) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

## Callers Checked

- `silk::dress`, `silk::paint_expression`, `silk::soak`, `silk.wesl`: Exercised via `silk::tests` (including new `metal_semi_pbr_preserves_anisotropy_and_keeps_silk_192_bytes`, `custom_face_map_ba_channels_and_custom_iris_blink_contract`, and `gleam_clamp_preserves_amber_hue_under_high_intensity`) and `tools/test_generate_yura_face_maps.py::test_shader_contract_matches_silk_wesl`.
- `gleam.wgsl`, `masonry.wesl`, `impostor.wesl`, `world.wgsl`: Exercised via `masonry::tests`, `impostor::tests`, `atmosphere::tests`, `silk::tests::gleam_clamp_preserves_amber_hue_under_high_intensity`, and `tools/audit_shaders.py --strict`.
- `scenery::palette`, `scenery::lighting`, `atmosphere::Front`: Exercised via `scenery::tests::oklab_palette_preserves_chroma_and_hue_through_rain_and_storm`, `scenery::tests::phase_and_weather_change_sky_and_sunlight`, `silk::tests::clear_midday_sun_leaves_the_painted_colors_unchanged`, `atmosphere::tests::far_colors_stay_in_range_and_end_in_the_mist`, and `atmosphere::tests::weather_light_moves_one_way_between_every_pair_and_lands_exactly`.

## Limitations

- **No Vulkan GPU render/capture run or human playtest** was performed in this slice (CPU-only verification). GPU `naga`/`wgpu` shader compilation, visual inspection of gaslamp amber gleam, brushed metal anisotropy, Yura face-map blush/occlusion, custom iris blink shading, Oklab rain lighting, and 1080p GPU frame timing (`unknown` here) remain for the combined rollup GPU QA run and human review.
- **Shared project indexes intentionally deferred to rollup:** `docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, and `docs/BACKLOG.md` were not modified per strict slice file disjointness; regenerate and verify `docs/ARCHITECTURE_MAP.md` at rollup time.
