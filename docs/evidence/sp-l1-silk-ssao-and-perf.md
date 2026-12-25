# Silk character SSAO, contact shadows, and fragment shader perf gating (Fix Swarm L1)

- Date: 2026-12-25 JST
- Tested commit: 72bfa9078e959c44411a0efb35686932e5f24179
- Base: origin/main at 94645d3910886a651b5c870d6837d8bcd8920b35
- Host: Windows x86_64 (`primary Windows 11 desktop`), CPU debug (`CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_BUILD_JOBS=2`)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client silk -- --test-threads=2` | 39 | 0 | 0 (507 filtered out) |
| `cargo test --locked -p elnath_client --bin elnath_client sunward_room_covers_the_head_samples -- --test-threads=2` | 1 | 0 | 0 (545 filtered out) |
| `cargo test --locked -p elnath_client --bin elnath_client the_shader_reads_the_baked_lanes_in_region_order -- --test-threads=2` | 1 | 0 | 0 (545 filtered out) |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 42 assets, 884 crates) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

## Callers checked

- `crates/elnath_client/src/silk.rs` (`Silk::register`, `Silk::dress`, `Silk` uniform layout, style cycling, and shader-contract unit tests): exercised by all 39 `silk` unit tests including 4 new shader-contract tests (`ssao_and_contact_shadow_bindings_are_guarded_and_fall_back_to_one`, `character_occlusion_protects_faces_and_grounds_creases_across_styles`, `sweep_and_portrait_samples_skip_when_unused`, `head_sunlight_gates_multi_tap_pcf_by_distance_past_near_cascade`) and updated `head_shares_one_soft_sun_shadow_and_keeps_a_floor`.
- `crates/elnath_client/src/scenery.rs` (`sunward_room_covers_the_head_samples` reading `HEAD_CLEARANCE_M` / `HEAD_SPREAD_M` from `silk.wesl`): exercised (1 passed).
- `crates/elnath_client/src/secondary/soft_tissue.rs` (`the_shader_reads_the_baked_lanes_in_region_order` and `a_silk_avatar_moves_through_one_small_buffer_and_never_touches_its_meshes`): exercised (2 passed).
- `crates/elnath_client/src/detail.rs` (`ScreenSpaceAmbientOcclusion` and `ContactShadows` camera attachment) and `crates/elnath_client/src/forward.wesl` / `crates/elnath_client/src/gleam.wgsl` (matching `@if(SCREEN_SPACE_AMBIENT_OCCLUSION)` and `@if(CONTACT_SHADOWS && DEPTH_PREPASS)` guards): inspected against Bevy `0.20.1` `mesh_view_bindings.wesl`, `shadow_sampling.wesl`, and `raymarch.wesl`.
- `crates/elnath_client/src/live.rs` (`silk_style_cycling_does_not_change_journal_or_replay`): exercised (1 passed, confirms presentation-only shading leaves simulation replay unchanged).

## Performance Pass

- Zero CPU/ECS hot-path heap allocations added (`silk.rs` runtime code unchanged; `Silk` uniform struct remains 192 bytes).
- Fragment shader sample reductions in `silk.wesl`:
  - `hair_ring` and `strand_specular` skip `textureSample(sweep, field_sampler, uv)` when `silk.has_sweep == 0u` (0 sweep samples vs. 1 per fragment).
  - `portrait` exits early before `fwidth` and `paint` reads when `stroke_blend <= 0.0` (idle/neutral face), and skips `textureSampleGrad(paint, ...)` outside the mouth box (`region <= 0.0`) during speech.
  - `head_sunlight` gates the 6 ring cascade PCF taps past `HEAD_PCF_FAR_M = 16.0` m (1 tap vs. 7 taps, 85.7% fewer directional shadow lookups on distant heads) with a smooth transition from `HEAD_PCF_NEAR_M = 10.0` m (keeping full 7-tap quality through portraits and the 7.0 m near cascade seam).
  - `ambient_occlusion` skips `textureLoad` on painted eye/detail surfaces (`ao_weight == 0.0`), and `touching` skips depth raymarching on faces/painted features, shadowed or back-lit pixels, and characters beyond `CONTACT_SHADOW_FAR_M = 24.0` m.
- Live 1080p GPU p50/p95 frame time delta: `unknown` (hidden Vulkan GPU suites deferred to sequential wave rollup).

## Limitations

- Hidden Vulkan GPU tests (`--qa-suite`, `--render-qa`, `--motion-qa`, `crowd`) were intentionally NOT run on this parallel slice per slice instructions to avoid GPU/build contention; WESL shader compilation on Vulkan and visual/timing verification across `Hybrid` / `Endfield` / `ZZZ` remain pending until the sequential RTX 2080 Ti rollup pass.
- No human visual playtest has reviewed the SSAO/contact shadow tuning yet.
- Shared docs (`docs/FEATURE_CATALOG.md`, `docs/ARCHITECTURE_MAP.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`, `docs/TOOL_RULESET.md`) were intentionally not modified to preserve strict file disjointness and will be synced at rollup.
