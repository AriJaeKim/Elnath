# Wave P2-C: 64 KiB 2D SVF/bent-normal GI map and instanced analytic gaslamp cones

- Date: 2026-12-26 JST
- Tested commit: `2bf076f20493e4d36422021ed2d15425b091b17f`
- Base: `origin/main` at `e24e76e84a66bbf57a3dfb79e1ca1d6c5cc0c826`
- Host: Windows 11, CPU only, debug build (`CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

## Commands

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client svf_gi -- --test-threads=4` | 7 | 0 | 0 (706 filtered out) |
| `cargo test --locked -p elnath_client --bin elnath_client cone -- --test-threads=4` | 12 (`cone::tests`: 7, `secondary::*cone*`: 5) | 0 | 0 (701 filtered out) |
| `cargo test --locked -p elnath_client --bin elnath_client atmosphere -- --test-threads=4` | 21 | 0 | 0 (692 filtered out) |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_client/src/svf_gi.rs crates/elnath_client/src/cone.rs` | pass (exit 0; 2 runtime files, 0 findings) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict crates/elnath_client/src/cone.wesl` | pass (exit 0; 1 shader, 120 loc, 1 binding, 0 errors, 0 warnings) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

### Deterministic unit tests

- `crates/elnath_client/src/svf_gi.rs` (7 tests):
  - `bake_exact_64_kib_footprint_and_determinism`: confirms exact `65_536 B` (`128 x 128 x 4`) RGBA8 texture footprint, `TextureFormat::Rgba8Unorm` Bevy `Image` dimensions, bit-for-bit determinism across repeated bakes on generated seed-42 settlement buildings, and parity between `bake_from_buildings` and `bake_from_roofs`.
  - `open_plaza_vs_narrow_alley_and_courtyard_svf_ordering`: verifies open plaza SVF (`~1.0`), narrow 3 m alley SVF (`< 0.5`), strict `courtyard < alley < plaza` ordering, and seed-42 plaza-center vs building-wall-side SVF ordering.
  - `bent_normal_points_away_from_occluding_wall_toward_open_sky`: verifies quantized 2D bent-normal XZ points away from `-X` and `+Z` walls toward open sky and settles near `(0, 1, 0)` in open sky.
  - `eave_and_porch_shelter_channel_matches_roof_footprint`: verifies `A = 1.0` beneath roof eave overhang and front doorway porch hood and `A = 0.0` in open sky.
  - `sample_world_xz_is_zero_alloc_and_nan_safe`: verifies `0` steady-state heap allocations over 1,024 bilinear samples via `crate::heap::allocs` and finite in-range outputs for `NaN`, `±Inf`, and out-of-bounds world coordinates.
  - `gtao_multi_bounce_restores_chroma_and_guards_extremes`: verifies Jimenez (2016) 5-FMA cubic GTAO multi-bounce boundaries (`ao = 0 -> 0`, `ao = 1 -> 1`, `albedo = 0 -> ao`), chromatic bounce (`red > blue` on warm brick without dropping below `ao`), monotonicity, and non-finite input guards.
  - `specular_occlusion_matches_frostbite_and_guards_extremes`: verifies Lagarde & de Rousiers (2014) Frostbite specular occlusion boundaries, grazing attenuation on smooth stone, rough convergence toward diffuse `ao`, and non-finite input guards.
- `crates/elnath_client/src/cone.rs` + `crates/elnath_client/src/cone.wesl` (7 tests):
  - `uniform_alignment_size_and_material_flags`: verifies `GaslampConeUniform` has 16-byte alignment, exact `48 B` Rust and `encase::ShaderSize` layout, `AlphaMode::Add`, prepass exclusion (`!enable_prepass()`), shadow exclusion (`!enable_shadows()`), detail toggle alignment (`Effects::FULL` on / `Effects::NONE` off), instanced zero-offset constructor, bounding cube mesh construction, and headless `cone::register` shader/material registration.
  - `analytic_cone_peaks_at_flame_and_vanishes_smoothly_at_outer_radius`: verifies exact peak at closest approach `d_perp = 0`, strict monotonic decay toward `1.1 m` (`detail::GLOW_M`), exact `0.0` at and beyond `1.1 m`, and smooth `< 1%` tail near `1.05 m`.
  - `analytic_cone_is_monotonically_denser_in_rain_and_storm`: verifies strictly increasing radiance across `rain ∈ [0.0, 0.25, 0.5, 0.75, 1.0]` and exact `MIST_RAIN / MIST_CLEAR` scaling ratio.
  - `analytic_cone_is_finite_and_non_negative_across_degenerate_and_extreme_rays`: verifies strictly finite, non-negative outputs across zero-length, sub-epsilon, strictly perpendicular (`u · D == 0`), flame-origin, backward, zero/negative `max_dist_m`, `1e6 m` far, zero `core_radius_m`, extreme anisotropy, and `NaN`/`±Inf` inputs.
  - `analytic_cone_matches_numerical_midpoint_quadrature`: verifies closed-form Pegoraro–Parker `atan` integral matches 2,000-step midpoint numerical quadrature on an oblique partial-chord ray to `< 1e-4` relative error.
  - `analytic_cone_cpu_vs_wgsl_contract_parity_and_zero_raymarch`: verifies `cone.wesl` matches Rust struct/constant contracts, uses cancellation-free `perp = u + d * t_closest` and `atan(s1 / a) - atan(s0 / a)`, and contains zero raymarch loops (`for`, `while`, `loop`), zero `discard;`, and zero `PREPASS_PIPELINE` tokens.
  - `analytic_cone_eval_is_zero_alloc`: verifies `0` heap allocations over 1,024 CPU evaluations via `crate::heap::allocs`.

## Callers checked

- `crates/elnath_client/src/atmosphere.rs`: visibility-only `pub(crate)` exposure of `GASLAMP_COLOR`, `PORCH_HOOD_HALF_W_M`, `PORCH_HOOD_DEPTH_M`, and `RoofFootprint` (plus `from_building` and `occludes`) so `svf_gi.rs` and `cone.rs` reuse existing shelter and gaslamp definitions without duplication; all 21 existing `atmosphere::tests::*` pass unchanged.
- `crates/elnath_client/src/detail.rs`: read-only consumption of existing `pub(crate)` `Effects`, `GLOW_M`, `MIST_CLEAR`, and `MIST_RAIN` constants (no edits required to `detail.rs`).
- `crates/elnath_client/src/main.rs`: added only `mod cone;` and `mod svf_gi;`; runtime shader/material wiring into `live.rs`, `masonry.wesl`, `silk.wesl`, and `scenery.rs` is deferred to the client rollup per strict disjoint slice ownership.

## Performance and good coding practices pass

- **Exact 64 KiB GI footprint and zero steady-state allocations:** `SvfGiMap` allocates one `65_536 B` RGBA8 buffer on region bake (`128 x 128 x 4`); `SvfGiMap::sample_world_xz` and `evaluate_analytic_cone` are directly asserted to make `0` heap allocations over 1,024 steady-state evaluations via `crate::heap::allocs`.
- **Zero-raymarch analytic cones:** `cone.wesl` computes the closed-form Pegoraro–Parker `atan` integral in `O(1)` ALU with cancellation-free perpendicular rejection (`perp = u + d * t_closest`), `AlphaMode::Add`, `Face::Front` back-face volume culling, and `!enable_prepass()`.
- **Presentation-only boundary:** neither `svf_gi.rs`, `cone.rs`, nor `cone.wesl` touches `Journal`, `Simulation`, `Atlas`, saves, or replay digests. All constants carry explicit unit suffixes (`_M`, `_PX`, `_BYTES`).
- **GPU frame-time delta:** `unknown` (no Vulkan GPU timing run executed in this slice).

## Limitations

- CPU-only verification: no hidden Vulkan GPU run (`--smoke`, `--qa-suite`, `--render-qa`, `--motion-qa`) and no human playtest were executed in this disjoint core slice. Live WESL compilation on Vulkan, visual inspection of instanced analytic gaslamp cones, and integration of `SvfGiMap` into world/character shaders remain for the client rollup gate.
- Shared documentation indexes (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were intentionally left untouched per disjoint slice ownership for the rollup integrator to regenerate and update.
