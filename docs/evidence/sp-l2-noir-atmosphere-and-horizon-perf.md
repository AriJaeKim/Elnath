# Silver Palace Victorian Noir Atmosphere, Puddles, Gaslamps + Horizon/Impostor Perf (#10 & #14)

- Date: 2026-12-25 JST
- Tested commit: `e0882ac28c615a5e29bc918bded98e31894571a0`
- Base: `origin/main` at `94645d3910886a651b5c870d6837d8bcd8920b35`
- Host: Windows (`secondary Windows 11 laptop`), CPU-only unoptimized test profile (`CARGO_BUILD_JOBS=1`, `CARGO_PROFILE_DEV_DEBUG=0`)

## Summary of Changes

1. **Horizon & Impostor Performance (#10 & #14):**
   - `crates/elnath_client/src/horizon.rs`: Added `last_centre: Option<RegionId>` to `Horizon` so `horizon::refresh` returns early on steady-state frames when `settled && last_centre == Some(centre) && !valley.is_changed() && !missing_drawn` (eliminating per-frame `neighbours()` / `missing` `Vec` and 200-entity `BTreeSet` rebuilds while remaining resilient to same-frame A→B→A double crossings). Gated `horizon::stage_neighbours` and `horizon::match_sky` on change detection (`Local<Option<Air>>` + `Assets::is_changed()`) for zero steady-state scans/allocations. Replaced `NoFrustumCulling` on the 24 neighbour tile tree-impostor entities with explicit `(bounds, NoAutoAabb)` so Bevy's `calculate_bounds` preserves the conservative crown-expanded `Aabb`.
   - `crates/elnath_client/src/impostor.rs`: Added cached `species_volumes()` (shared by both `bake()` and `cards_aabb()` as a single source of truth) and `cards_aabb()` computing tight conservative local-space `Aabb` bounds enclosing all billboard corners (`±sqrt(2) * radius` XZ, `±radius` Y) from any view direction, paired with `cards()`.
   - `crates/elnath_client/src/impostor.wesl`: Eliminated the redundant 5th texture fetch (`textureSample(sheet, brush, uv).a` replaced by reusing `a.a`/`b.a`/`c.a`), captured `dpdx(uv)`/`dpdy(uv)` in uniform control flow, moved `if paint.a < LEAF_CUT { discard; }` ahead of the normal texture lookup, and switched the post-discard normal lookup to `textureSampleGrad(normals, brush, uv, uv_dx, uv_dy)` (3 fetches on discarded pixels vs. 5 previously; 4 on surviving pixels vs. 5).
2. **Silver Palace Victorian Noir Atmosphere, Wet Puddles & Gaslamps (Slice L3):**
   - `crates/elnath_client/src/masonry.rs` & `crates/elnath_client/src/masonry.wesl`: Added `Weathered::nocturne` (fitting in existing 48-byte uniform padding) and `nocturne(TimeOfDay)`, gated `masonry::soak` on `Local<Option<(f32, f32)>>` + `!materials.is_changed()`, enhanced wet cobblestone micro-puddle breakup (fine-scale wash + mortar/depression pooling ahead of broad basins, smooth dry→wet transition, high-gloss `PUDDLE_ROUGHNESS = 0.055` with specular AA `steadied`, distance/wetness-gated rain-ripple normal perturbation), and added cool Victorian noir blue-slate ambient fill / crevice shadow contrast at `Dusk`/`Night`.
   - `crates/elnath_client/src/gleam.wgsl` & `crates/elnath_client/src/atmosphere.rs`: Enhanced warm amber gaslamp core-to-rim color shift and falloff (`LAMP_CORE_TINT`, `LAMP_RIM_TINT`, `LAMP_CORE_D2_M2`, `GLEAM_LIMIT = 7.5`), smoothed raindrop ripple birth/death envelope in `rings()`, tuned gaslamp color/range/night contrast (`GASLAMP_COLOR`, `GASLAMP_RANGE_M = 9.5`, `NIGHT_LAMP_GAIN = 1.25` eased smoothly across the Dusk→Night boundary via `night_warmth()`), and added precomputed `RoofFootprint` shelter volumes (matching `facade::roof` swept gable + `EAVE_M` overhang + front porch hood) in `Palette::roofs` so rain particles do not fall through cottage or forge roofs.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- horizon impostor masonry atmosphere --test-threads=1` | 46 | 0 | 0 (506 filtered out) |
| `git diff --check` | pass (exit 0) | 0 | 0 |

## Callers Checked

- `horizon::refresh`, `horizon::stage_neighbours`, `horizon::match_sky`, `horizon::draw`: Exercised via `horizon::tests` (`refresh_returns_early_when_settled_and_re_runs_on_crossing`, `refresh_redraws_after_same_frame_double_crossing_back_to_same_region`, `neighbour_impostor_cards_use_explicit_aabb_for_frustum_culling` with `bevy::camera::visibility::calculate_bounds` scheduled in `PostUpdate`, `match_sky_skips_steady_state_frames_and_catches_new_materials`, `horizon_stays_within_budget`, `rings_and_cards_follow_the_sky_and_style_without_new_assets`) and `live::tests::a_warm_horizon_spares_crossings_every_generation_and_changes_no_byte`.
- `impostor::cards`, `impostor::cards_aabb`, `impostor::bake`, `impostor.wesl`: Exercised via `impostor::tests` (`cards_aabb_encloses_billboard_corners_from_every_view_direction`, `impostor_shader_discards_before_normal_lookup_without_redundant_fifth_fetch`, `impostor_atlas_is_deterministic_and_nonempty`, `cards_carry_each_tree_once`) and `horizon::draw`.
- `masonry::soak`, `masonry::refresh`, `masonry::nocturne`, `masonry.wesl`, `gleam.wgsl`: Exercised via `masonry::tests` (`wet_puddle_ripple_and_noir_contracts_stay_bounded_and_smooth`, `soak_skips_steady_state_frames_and_tracks_nocturne`, `every_stone_soaks_and_dries_with_the_weather`) and `atmosphere::tests::settled_rain_and_paving_stop_uploading`.
- `atmosphere::lantern`, `atmosphere::illuminate`, `atmosphere::night_warmth`, `atmosphere::spawn`, `atmosphere::animate`, `RoofFootprint`: Exercised via `atmosphere::tests` (`roof_footprints_occlude_rain_under_cottage_and_forge_roofs`, `gaslamps_emit_warm_amber_pools_with_stronger_night_contrast`, `weather_reuses_pool_and_fades_lights`, `rain_motes_and_wet_paving_move_one_way_between_every_pair_and_land_exactly`).

## Limitations

- **No Vulkan GPU render/capture run or human playtest** was performed in this slice (CPU-only tests per host guardrails). WGSL/WESL shader compilation against `naga`/`wgpu`, visual verification of cobblestone micro-puddles/ripples, gaslamp warm-vs-noir contrast, roof rain occlusion in motion, and 1080p frame-time before/after measurements remain for the combined rollup GPU QA run and human review.
- **Shared docs intentionally deferred to rollup:** `docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, and `docs/BACKLOG.md` were not modified per strict file disjointness; `python -I -B tools/generate_architecture_map.py` must be run at rollup time.
