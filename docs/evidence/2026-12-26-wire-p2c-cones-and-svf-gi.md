# Wire Wave P2-C Analytic Gaslamp Cones and 64 KiB PlazaSvfGi Resource

- Date: 2026-12-26 JST
- Tested commit: `2c98736c36fc60e0249afb154b3dfbff06f0a132`
- Base: `origin/main` at `776ebc2cfa56fbdc36b3ea037d600c6701f27c30`
- Host: Windows x86_64, CPU-only debug/test profile (`-j 2`, no GPU/Vulkan capture)

## Summary of Changes

1. **Live Analytic Gaslamp Cones (`cone.rs`, `atmosphere.rs`, `main.rs`):**
   - Registered `cone::register(&mut app)` (`MaterialPlugin::<GaslampConeUniform>::default()` and `cone.wesl`) in `crates/elnath_client/src/main.rs` and removed the module-wide `expect(dead_code)` on `cone.rs` (retaining targeted expectations only on CPU-reference helpers verified by unit tests).
   - Added `cone::GaslampCone { lamp: Entity }` marker component.
   - Updated `atmosphere::spawn` to spawn a shared back-face bounding cube mesh (`cone::cone_volume_mesh(CONE_RADIUS_M)`) as a child of each gaslamp at `lamp_sites(valley, centre)` carrying `GaslampConeUniform::instanced(cone_intensity_from_lumens(lumens), 0.0)` (warm Victorian amber tint, local center `(0, 0, 0)` transformed by the parent lamp's flame `Transform` so `cone.wesl` tracks world position and `Sway` without double translation).
   - Added `attach_missing_cones` so street prop lanterns spawned by `scenery::spawn` also receive analytic `GaslampCone` child meshes on creation with zero work on steady-state frames. Child `GaslampCone` entities omit `RegionVisual` so Bevy 0.20.1 recursive parent `despawn()` removes them cleanly without double-despawn on region transitions.
   - Replaced per-lamp `VolumetricLight` / `FogVolume` raymarching toggles in `atmosphere::lantern` and `atmosphere::glow` with zero-allocation per-frame updates of `GaslampConeUniform` intensity (from live `PointLight.intensity`, `Effects::glow`, and local `PlazaSvfGi` shelter gain), rain scatter density (`shade.rain`), and `Visibility` (skipping asset writes when settled).
   - Kept `detail.rs` untouched per disjoint slice ownership; scoped `#[cfg_attr(not(test), expect(dead_code, ...))]` on `mod detail;` in `main.rs` for legacy `detail::mist()` (still exercised by `cone::tests::intensity_scales_with_lumens_and_matches_the_fog_volume`) until rollup cleanup.
2. **Live 64 KiB `PlazaSvfGi` Resource (`svf_gi.rs`, `atmosphere.rs`, `main.rs`):**
   - Added `svf_gi::PlazaSvfGi` Bevy `Resource` wrapping the deterministic `65,536 B` `SvfGiMap` plus representative building eave height, `svf_gi::register(&mut app)`, and `svf_gi::lantern_shelter_gain`.
   - Baked `PlazaSvfGi::from_roofs(&roofs)` once per region stream in `atmosphere::spawn` from the spawned plaza/valley building footprints and inserted it as a `Resource`.
   - Consumed `PlazaSvfGi::sample_world_xyz(pos, ground_y, eave_height)` in two live presentation-only systems without touching simulation, saves, or replay:
     - `atmosphere::glow`: modulates each gaslamp cone's warm scattering contrast from local eave/alley shelter (`svf_gi::lantern_shelter_gain`).
     - `atmosphere::update_local_gi`: samples the traveler's position into `LocalGiBalance` (`sky_fill` via `gtao_multi_bounce`, `spec_occlusion` via `specular_occlusion`, `lantern_fill_gain`) with zero heap allocations and change-gated `set_if_neq`.
3. **Unit & Hotpath Tests (`atmosphere.rs`):**
   - `gaslamps_spawn_analytic_cones_and_scale_with_lamp_intensity_and_rain`: verifies cones spawn at every `lamp_sites` entry, `attach_missing_cones` attaches a child `GaslampCone` (without `RegionVisual`) to standalone lanterns lacking `ConeAttached`, zero `FogVolume`/`VolumetricLight` components exist, intensities scale with `cone_intensity_from_lumens` and night gain, rain scatter scales `MIST_CLEAR` → `MIST_RAIN`, daytime and `Effects::NONE` hide/zero cones, steady-state `glow` performs 0 heap allocations and 0 redundant asset uploads, and despawning every `RegionVisual` entity cleanly despawns all lanterns and child cones with zero double-despawn errors.
   - `plaza_svf_gi_resource_bakes_64kib_and_modulates_eave_shelter`: verifies `PlazaSvfGi` bakes exact `65,536 B`, returns higher `eave_shelter` and lower `svf` under building eaves than in open plaza, fades to open sky above eave height, drives live `LocalGiBalance`, and performs 0 heap allocations in steady-state `update_local_gi`.

## Commands (on `2c98736c36fc60e0249afb154b3dfbff06f0a132`)

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -j 2 -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- atmosphere:: cone:: svf_gi::` | 44 | 0 | 0 (819 filtered out) |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `git diff --check` | pass (exit 0) | 0 | 0 |

Earlier slice-wide checks on `2eb04057e61f22ca067f6ca86fc03e2ed5b5b2ae` (unchanged files outside `atmosphere.rs`): `detail::` + `live::tests` (7 passed, 0 failed), `tools/audit_shaders.py --strict` (11 shaders, 0 errors/warnings), `tools/lint_hotpaths.py` (0 new findings).

## Callers Checked

- `main.rs::main`, `main.rs::stream`: registers `cone::register` and `svf_gi::register`; passes optional `Assets<GaslampConeUniform>` to `atmosphere::spawn` (exercised by `live::tests::stream_furnishes_the_streets_within_the_entity_budget`, `live::tests::connected_help_and_news_share_the_hud_and_addressed_face_once`, and `live::tests::the_first_rain_eases_streaks_motes_and_paving_and_leaves_replay_unchanged`).
- `atmosphere::register`, `atmosphere::spawn`, `atmosphere::lantern`, `atmosphere::attach_missing_cones`, `atmosphere::glow`, `atmosphere::update_local_gi`: exercised by `atmosphere::tests` (`gaslamps_spawn_analytic_cones_and_scale_with_lamp_intensity_and_rain`, `plaza_svf_gi_resource_bakes_64kib_and_modulates_eave_shelter`, `gaslamps_emit_warm_amber_pools_with_stronger_night_contrast`, `weather_reuses_pool_and_fades_lights`, `roof_footprints_occlude_rain_under_cottage_and_forge_roofs`).
- `cone::register`, `cone::GaslampCone`, `cone::GaslampConeUniform`, `cone::cone_volume_mesh`, `cone::cone_intensity_from_lumens`, `cone::cones_enabled`, `cone.wesl`: exercised by all 11 `cone::tests` and `atmosphere::tests::gaslamps_spawn_analytic_cones_and_scale_with_lamp_intensity_and_rain`.
- `svf_gi::PlazaSvfGi`, `svf_gi::register`, `svf_gi::lantern_shelter_gain`, `svf_gi::gtao_multi_bounce`, `svf_gi::specular_occlusion`: exercised by all 10 `svf_gi::tests` and `atmosphere::tests::plaza_svf_gi_resource_bakes_64kib_and_modulates_eave_shelter`.
- `detail::tests` and `scenery::spawn` street lamps: verified `detail::tests` (4/4) and `live::tests::stream_furnishes_the_streets_within_the_entity_budget` pass with zero regressions and replay digest parity (`the_first_rain_eases_streaks_motes_and_paving_and_leaves_replay_unchanged`).

## Limitations

- **CPU-only verification:** No GPU/Vulkan render capture (`--smoke`, `--qa-suite`, `--render-qa`) or human playtest was run in this slice. Visual verification of analytic gaslamp cones against opaque prepass depth, rain density scaling, and 1080p frame-time delta vs. legacy `FogVolume` raymarching remains for the combined GPU QA run and human review.
- **Disjoint slice scope:** `detail.rs` (legacy `detail::mist()` / `VolumetricFog` camera toggle) and shared docs (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were intentionally not edited to preserve strict per-slice file ownership; rollup should update the shared indexes and optionally retire `detail::mist()`.
