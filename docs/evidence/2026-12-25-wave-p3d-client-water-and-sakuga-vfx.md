# Wave P3-D (Client): Prepass-Excluded Water Optics, Caustics, Snow SSS & 3-Draw Sakuga VFX (`P53`, `P66`)

- Date: 2026-12-25 JST
- Tested commit: `8e59d5b3c49a4617800d2acc66d5a7212140807a`
- Base: `origin/main` at `4ba488ebeaebadacd43b25f1fe6cfa4cc1b0f140`
- Host: Windows x86_64, Rust debug/test profile (`CARGO_BUILD_JOBS=4`, `--test-threads=4`, `--locked`), CPU unit verification (no GPU capture run in this slice)

## Scope

1. **Prepass-Excluded Water Optics, Caustics & Snow SSS (`P53`)** — `crates/elnath_client/src/water.rs`, `crates/elnath_client/src/water.wesl`:
   - `WaterOptics` (`#[repr(C, align(16))]`, `96` bytes, 6 `vec4<f32>` lanes, `Asset` + `TypePath` + `AsBindGroup` + `ShaderType` + `Material`) with private uniform fields, read-only lane accessors, validated builder (`WaterOptics::builder()` / `WaterOptics::sanitized()`), and exact Rust/WGSL size, alignment, and field-offset tests.
   - Prepass exclusion (`WaterOptics::prepass_enabled() -> false`, `Material::enable_prepass() -> false`, `Material::enable_shadows() -> false`, `AlphaMode::Blend`).
   - Beer-Lambert depth absorption (`exp(-depth_m * extinction_rgb)`) with clamped finite depth and smooth shallow-shore foam mask (`depth_m < foam_band_m`).
   - Schlick Fresnel (`F0 = 0.02`), Gerstner-free 2-octave animated analytic normal ripples with identical world-XZ period wrapping (`wrap_world_xz`) and frequency/speed clamps (`MAX_RIPPLE_FREQ_RAD_M`, `MAX_RIPPLE_SPEED_RAD_S`) in Rust and WGSL, stylized dual-layer Voronoi/interference shore caustics faded smoothly by depth, rain wetness, and night factor, and wrap-diffuse snow subsurface scattering (`snow_sss_tint`).
   - Overflow and numeric safety: Rust (`water.rs`) enforces finite, domain-clamped uniform construction (`WaterOptics::sanitized()` / `WaterOpticsBuilder`) and guards non-finite inputs; WGSL (`water.wesl`) assumes finite sanitized uniforms and bounded world coordinates, scaling vectors by `max_abs` before squaring in `safe_normalize` and clamping finite inputs/periods (`MAX_WRAP_INPUT`, `MIN_DENOM`, depth/tint/ripple/caustic bounds) to prevent overflow, division-by-zero, and `pow`/`sqrt` edge hazards. CPU reference evaluator mirrors `water.wesl` with negative-coordinate and large-coordinate parity tests.
2. **3-Draw `<= 512`-Particle *Sakuga* VFX Pool (`P66`)** — `crates/elnath_client/src/vfx.rs`:
   - Fixed-capacity `SakugaPool` (`MAX_SAKUGA_PARTICLES = 512`) with zero runtime heap allocations during `spawn()`, `spawn_burst()`, `step()`, `build_draw_batches()`, and `clear()`, verified via the crate counting allocator (`heap::allocs`).
   - Strictly `3` draw buckets (`SakugaBucket::AdditiveSpark`, `AlphaRibbon`, `DistortionRing`; `BUCKET_COUNT = 3`) with deterministic lowest-priority then oldest wrapping-age (`current_seq.wrapping_sub(slot.spawn_seq)`, safe across `u64::MAX -> 0` rollover) then lowest-slot-index recycling at the `512` hard cap.
   - Stepped `12 fps` / `24 fps` anime hold-frame quantization (`stepped_frame_t`), impact hit-stop freeze frames (`freeze_ticks`), velocity-aligned stretch quad parameters (`stretch_along_velocity`), strict non-finite rejection on `spawn`, and deterministic LCG seeding (`VfxRng`, using `f64` intermediates in `range_f32` so extreme finite bounds like `(-f32::MAX, f32::MAX)` do not overflow) with zero `SystemTime`/`Instant`/thread-local RNG.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client water -- --test-threads=4` | 17 (12 new `water::tests::*`, 5 existing) | 0 | 0 (667 filtered out) |
| `cargo test --locked -p elnath_client --bin elnath_client vfx -- --test-threads=4` | 10 (10 new `vfx::tests::*`) | 0 | 0 (674 filtered out) |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_client/src/water.rs crates/elnath_client/src/vfx.rs` | pass (exit 0, 0 findings) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict crates/elnath_client/src/water.wesl` | pass (exit 0, 0 errors, 0 warnings; `loc=303`) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0; verified after Commit 2) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, 0 findings; verified after Commit 2) | 0 | 0 |

## Performance & Good Coding Practices Pass

- **Zero hot-path heap allocations:** Both `WaterOptics::evaluate_surface` (`128` evaluations) and `SakugaPool` (`700` spawns past cap + `32`-particle burst + `40` simulation steps & 3-bucket draw-batch packs + `clear`) measured `0` heap allocations via `crate::heap::allocs`.
- **Single simulation authority:** Strictly presentation-only client modules; zero writes to `Journal`, zero simulation/replay digest mutations, zero `SystemTime`/`Instant`/thread-local RNG.
- **Shader hygiene:** `water.wesl` uses `0` `textureSample*` calls, `1` uniform binding (`96 B`, 16-byte aligned), `0` prepass paths, assumes finite sanitized uniforms and bounded world coordinates with `max_abs`-scaled normalization and bounded period wrapping, and passes `tools/audit_shaders.py --strict` with `0` errors and `0` warnings.
- **Privacy hygiene:** Confirmed zero local Windows paths, hostnames, personal names, or emails across all added and modified files.

## Callers checked

None yet beyond module registration (`mod vfx;` and `mod water;` in `crates/elnath_client/src/main.rs`) and the 22 new unit tests (`12` in `water::tests`, `10` in `vfx::tests`) exercising every public API, optical formula, CPU-vs-WGSL ripple parity on negative/large coordinates, validated uniform construction, rollover eviction, extreme finite RNG bounds, and zero-allocation invariants. Scene/pipeline wiring and index updates (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) are deferred to the Wave P3 client rollup per slice ownership rules.

## Limitations

- Hidden Vulkan GPU rendering/capture (`--render-qa`, `--qa-suite`) and human visual playtesting were not run in this standalone slice; `water.wesl` shader compilation on a live Vulkan pipeline and GPU frame timing will be exercised when `water::register` and `SakugaPool` rendering are wired in the Wave P3 client rollup.
- Full workspace tests outside the `water` and `vfx` filters were not run in this slice; all 5 existing client tests matching `water` (`scenery`, `street`, `paint`, `garden`, `facade`) passed alongside the 22 new tests.
