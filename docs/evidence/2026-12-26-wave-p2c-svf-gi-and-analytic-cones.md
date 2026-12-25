# Wave P2-C: 64 KiB 2D SVF/bent-normal GI map and instanced analytic gaslamp cones

- Date: 2026-12-26 JST
- Tested commit: `97c8d6e65fb4756b3b8823e2733ed6b1cc07daf2` (fixes the blind-review findings on `5dbf40743c420aeba57f07c700ec47ae8fb7507a`)
- Base: `origin/main` at `e24e76e84a66bbf57a3dfb79e1ca1d6c5cc0c826`
- Host: Windows 11, CPU only, debug build (`CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

## Commands

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client svf_gi -- --test-threads=4` | 10 | 0 | 0 (710 filtered out) |
| `cargo test --locked -p elnath_client --bin elnath_client cone -- --test-threads=4` | 16 (`cone::tests`: 11, `secondary::*cone*`: 5) | 0 | 0 (704 filtered out) |
| `cargo test --locked -p elnath_client --bin elnath_client atmosphere -- --test-threads=4` | 21 | 0 | 0 (699 filtered out) |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_client/src/svf_gi.rs crates/elnath_client/src/cone.rs` | pass (exit 0; 2 runtime files, 0 findings) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict crates/elnath_client/src/cone.wesl` | pass (exit 0; 1 shader, 144 loc, 1 binding, 1 `@if` guard, 0 errors, 0 warnings) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings across tracked files) | 0 | 0 |
| `git diff --check e24e76e84a66bbf57a3dfb79e1ca1d6c5cc0c826..HEAD` | pass (exit 0) | 0 | 0 |

### Offline shader compile

A scratch program outside the repository loaded `cone.wesl` and the Bevy 0.20.1 `.wesl` sources into Bevy's own `ShaderCache`, then parsed and validated the output with `naga` 30.0.2. All 5 variants passed: no prepass, `DEPTH_PREPASS`, `DEPTH_PREPASS` + `NORMAL_PREPASS`, `MULTISAMPLED`, and `DEPTH_PREPASS` + `MULTISAMPLED`. The depth texture is bound only in the three depth-prepass variants, as `texture_depth_2d` or `texture_depth_multisampled_2d`. The program set the shader definitions by hand and created no GPU pipeline.

## Review findings fixed

| Finding | Fix |
|---|---|
| P1-1: opaque geometry hid the whole glow | The pipeline uses `CompareFunction::Always` with depth writes off. `cone.wesl::scene_limit_m` ends the ray at the prepass depth and keeps the back-face distance for sky pixels or when `DEPTH_PREPASS` is absent. |
| Found while fixing P1-1: a wall behind the flame brightened the glow | The phase midpoint moved with the clamped ray end, which made the glow about 3 times too bright with a wall 0.3 m behind the flame. The midpoint now ignores the scene clamp. |
| P2-1: exposure and lumens ignored | `fragment` multiplies by `view.exposure`. `cone_intensity_from_lumens` gives `2.7 * lumens`, which is the `light_intensity * scattering` of `detail::mist` without the `4 * pi` that the cone's phase already carries. |
| P2-2: dark bands beside walls | Open-air SVF and bent normals spread two texels into walls before encoding. Eave shelter is not spread. |
| P2-3: no height contract | `sample_world_xyz` keeps the street value up to the eave, then fades to open sky over 1 m. `sample_world_xz` documents that it is for street level only. |
| P3 | Removed the unmeasured timing claim. Documented the lamp-center transform, phase midpoint, batching, eave-height and flat-ground limits. The bake writes to a fixed-size array, so the conversion with the all-zero fallback is gone. |

### Deterministic unit tests

- `crates/elnath_client/src/svf_gi.rs` (10 tests):
  - `bake_exact_64_kib_footprint_and_determinism`: confirms exact `65_536 B` (`128 x 128 x 4`) RGBA8 texture footprint, `TextureFormat::Rgba8Unorm` Bevy `Image` dimensions, bit-for-bit determinism across repeated bakes on generated seed-42 settlement buildings, and parity between `bake_from_buildings` and `bake_from_roofs`.
  - `open_plaza_vs_narrow_alley_and_courtyard_svf_ordering`: verifies open plaza SVF (`~1.0`), narrow 3 m alley SVF (`< 0.5`), strict `courtyard < alley < plaza` ordering, and seed-42 plaza-center vs building-wall-side SVF ordering.
  - `bent_normal_points_away_from_occluding_wall_toward_open_sky`: verifies quantized 2D bent-normal XZ points away from `-X` and `+Z` walls toward open sky and settles near `(0, 1, 0)` in open sky.
  - `eave_and_porch_shelter_channel_matches_roof_footprint`: verifies `A = 1.0` beneath roof eave overhang and front doorway porch hood and `A = 0.0` in open sky.
  - `sample_world_xz_is_zero_alloc_and_nan_safe`: verifies `0` steady-state heap allocations over 1,024 steps that call both `sample_world_xz` and `sample_world_xyz`, via `crate::heap::allocs`, and finite in-range outputs for `NaN`, `±Inf`, and out-of-bounds world coordinates.
  - `samples_beside_a_wall_match_the_open_air_there`: samples 0.01 m outside each face of a 5 m wall box whose faces lie on texel boundaries. SVF stays within 0.06 of a direct evaluation at that point, and the bent normal keeps at least 75% of its outward lean (60% beside a corner).
  - `a_thin_wall_favors_neither_side`: a one-texel wall takes the average of both sides.
  - `samples_fade_to_open_sky_above_the_eave`: the sample equals the street value up to the eave, brightens steadily through the fade, and is exactly open sky above it, including over a building's closed middle. Non-finite positions and ground heights return open sky.
  - `gtao_multi_bounce_restores_chroma_and_guards_extremes`: verifies Jimenez (2016) 5-FMA cubic GTAO multi-bounce boundaries (`ao = 0 -> 0`, `ao = 1 -> 1`, `albedo = 0 -> ao`), chromatic bounce (`red > blue` on warm brick without dropping below `ao`), monotonicity, and non-finite input guards.
  - `specular_occlusion_matches_frostbite_and_guards_extremes`: verifies Lagarde & de Rousiers (2014) Frostbite specular occlusion boundaries, grazing attenuation on smooth stone, rough convergence toward diffuse `ao`, and non-finite input guards.
- `crates/elnath_client/src/cone.rs` + `crates/elnath_client/src/cone.wesl` (11 tests):
  - `uniform_alignment_size_and_material_flags`: verifies `GaslampConeUniform` has 16-byte alignment, exact `48 B` Rust and `encase::ShaderSize` layout, `AlphaMode::Add`, prepass exclusion (`!enable_prepass()`), shadow exclusion (`!enable_shadows()`), detail toggle alignment (`Effects::FULL` on / `Effects::NONE` off), instanced zero-offset constructor, bounding cube mesh construction, and headless `cone::register` shader/material registration.
  - `analytic_cone_peaks_at_flame_and_vanishes_smoothly_at_outer_radius`: verifies exact peak at closest approach `d_perp = 0`, strict monotonic decay toward `1.1 m` (`detail::GLOW_M`), exact `0.0` at and beyond `1.1 m`, and smooth `< 1%` tail near `1.05 m`.
  - `analytic_cone_is_monotonically_denser_in_rain_and_storm`: verifies strictly increasing radiance across `rain ∈ [0.0, 0.25, 0.5, 0.75, 1.0]` and exact `MIST_RAIN / MIST_CLEAR` scaling ratio.
  - `analytic_cone_is_finite_and_non_negative_across_degenerate_and_extreme_rays`: verifies strictly finite, non-negative outputs across zero-length, sub-epsilon, strictly perpendicular (`u · D == 0`), flame-origin, backward, zero/negative `max_dist_m`, `1e6 m` far, zero `core_radius_m`, extreme anisotropy, and `NaN`/`±Inf` inputs.
  - `analytic_cone_matches_numerical_midpoint_quadrature`: verifies closed-form Pegoraro–Parker `atan` integral matches 2,000-step midpoint numerical quadrature on an oblique partial-chord ray, with the same midpoint phase on both sides, to `< 1e-4` relative error.
  - `analytic_cone_cpu_vs_wgsl_contract_parity_and_zero_raymarch`: verifies `cone.wesl` matches Rust struct/constant contracts, uses cancellation-free `perp = u + d * t_closest` and `atan(s1 / a) - atan(s0 / a)`, and contains zero raymarch loops (`for`, `while`, `loop`), zero `discard;`, and zero `PREPASS_PIPELINE` tokens.
  - `pipeline_never_depth_rejects_or_writes_the_volume`: runs the descriptor changes on a reverse-Z depth state and on a descriptor without depth, and checks that `specialize` calls them.
  - `glow_stops_at_the_nearest_opaque_surface`: uses Bevy's own reverse-Z projection on the CPU mirror of `scene_limit_m`. Covers the lantern's paper box, a wall inside the volume, a wall in front of it (zero glow), a wall past it (no change) and sky depth `0`. Moving a surface away never dims the glow.
  - `intensity_scales_with_lumens_and_matches_the_fog_volume`: a 6400 lm lamp glows 6400 / 4300 as bright as a 4300 lm one, and the cone constants match the `FogVolume` that `detail::mist` spawns.
  - `shader_clamps_to_scene_depth_and_applies_exposure`: checks the guarded prepass code and a single exposure multiply in the shader source.
  - `analytic_cone_eval_is_zero_alloc`: verifies `0` heap allocations over 1,024 CPU evaluations via `crate::heap::allocs`.

## Callers checked

- `crates/elnath_client/src/atmosphere.rs`: visibility-only `pub(crate)` exposure of `GASLAMP_COLOR`, `FORGE_LUMENS`, `PORCH_HOOD_HALF_W_M`, `PORCH_HOOD_DEPTH_M`, and `RoofFootprint` (plus `from_building` and `occludes`) so `svf_gi.rs` and `cone.rs` reuse existing shelter and gaslamp definitions without duplication; all 21 existing `atmosphere::tests::*` pass unchanged.
- `crates/elnath_client/src/detail.rs`: read-only consumption of existing `pub(crate)` `Effects`, `GLOW_M`, `MIST_CLEAR`, and `MIST_RAIN` constants (no edits required to `detail.rs`).
- `crates/elnath_client/src/main.rs`: added only `mod cone;` and `mod svf_gi;`; runtime shader/material wiring into `live.rs`, `masonry.wesl`, `silk.wesl`, and `scenery.rs` is deferred to the client rollup per strict disjoint slice ownership.

## Performance and good coding practices pass

- **Exact 64 KiB GI footprint and zero steady-state allocations:** `SvfGiMap` allocates one `65_536 B` RGBA8 buffer on region bake (`128 x 128 x 4`), plus temporary bake-time scratch; `SvfGiMap::sample_world_xz`, `SvfGiMap::sample_world_xyz` and `evaluate_analytic_cone` are directly asserted to make `0` heap allocations over 1,024 steady-state evaluations via `crate::heap::allocs`.
- **Zero-raymarch analytic cones:** `cone.wesl` computes the closed-form Pegoraro–Parker `atan` integral in `O(1)` ALU plus one depth load, with cancellation-free perpendicular rejection (`perp = u + d * t_closest`), `AlphaMode::Add`, `Face::Front` back-face volume culling, and `!enable_prepass()`.
- **Presentation-only boundary:** neither `svf_gi.rs`, `cone.rs`, nor `cone.wesl` touches `Journal`, `Simulation`, `Atlas`, saves, or replay digests. All constants carry explicit unit suffixes (`_M`, `_PX`, `_BYTES`).
- **GPU frame-time delta:** `unknown` (no Vulkan GPU timing run executed in this slice).

## Limitations

- CPU-only verification: no hidden Vulkan GPU run (`--smoke`, `--qa-suite`, `--render-qa`, `--motion-qa`) and no human playtest were executed in this disjoint core slice. Pipeline creation on Vulkan, visual inspection of instanced analytic gaslamp cones, and integration of `SvfGiMap` into world/character shaders remain for the client rollup gate.
- Cone cameras need a `DepthPrepass`. Without one, or behind an opaque material that skips the prepass, a lamp glows through whatever is in front of it. With MSAA, sample 0 stands for the whole pixel.
- The cone evaluates its phase function once, at the chord midpoint. From outside the volume that is `s_mid = 0`, so forward scattering has no directional effect there. At the default anisotropy of 0.35, an open view near the flame is about a third dimmer than the full phase integral (estimated in a separate script, not a test).
- An entity placed by its `Transform` must use `GaslampConeUniform::instanced`, or the lamp position is applied twice. Transparent sorting by distance can split lamps into several draws, so one instanced batch is not guaranteed.
- The SVF map holds street-level values and assumes that every wall stands on the same flat ground and ends at its eave. It ignores terrain slopes, gables and ridges. Use `sample_world_xyz` for points that can rise above an eave; the caller supplies the ground and eave heights, and a taller neighbor does not shade a roof.
- Beside a building corner the 1 m texels round off the bent normal.
- Shared documentation indexes (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were intentionally left untouched per disjoint slice ownership for the rollup integrator to regenerate and update.
