# Wave N1-A: Cobble seam alignment and gaslamp wall occlusion

- Date: 2026-12-25 JST
- Tested commit: `1bd103105d77ecb681238d3fc7ba094fb1f1a8dd`
- Base: `origin/main` at `0b47ded6254dae62207f23942388bd08c488e44c`
- Host: Windows 11, CPU only, debug build (`CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

## Commands

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client -- --test-threads=4` | 627 (`src/main.rs`: 625, `tests/motion_qa.rs`: 2, `tests/qa_suite.rs`: 0, `tests/render_qa.rs`: 0) | 0 | 21 (6 in `src/main.rs` opt-in profiles/audio/crowd, 8 in `tests/motion_qa.rs`, 3 in `tests/qa_suite.rs`, 4 in `tests/render_qa.rs` requiring Vulkan/desktop session) |
| `python -I -B tools/audit_shaders.py` | pass (exit 0; 9 shaders, 0 errors, 0 warnings) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings across tracked files) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 42 assets, 896 crates, 0 errors) | 0 | 0 |
| `git diff --check 0b47ded6254dae62207f23942388bd08c488e44c..HEAD` | pass (exit 0) | 0 | 0 |

### Deterministic unit tests (`crates/elnath_client/src/masonry.rs`)

- `masonry::tests::cobble_courses_align_across_all_four_road_plaza_seams`: verifies outer road-to-plaza U/V/tangent continuity across all four approaches and carriageways (including cardinals and off-centre widths without exclusions), monotonic `C^1` road-apron easing from concentric plaza courses to straight road courses over `2.4 m`, parallel road stability, and seed-42 entering roads.
- `masonry::tests::cobble_inner_plaza_seam_aligns_actual_generated_ring_and_border_vertices`: runs `scenery::spawn` on seed 42, checks every rendered boundary vertex of the generated `rings` inlay mesh around all four edges and all four corners against the outer border slab with zero exclusions, and barycentrically verifies radial and orthogonal edge-normal seam crossings at cardinals, `(±2.24, ±0.80)` m, `(0.80, 2.24)` / `(-0.80, -2.24)` m, the `r = 2.40 m` radius `(±2.24, r240_offset)` m, `(±2.24, ±1.0)` m (with `(-2.24, -1.0)` added in Rollup N), `(1.0, 2.24)` / `(-1.0, -2.24)` m, and all four corners `(±2.24, ±2.24)` m.
- `masonry::tests::gaslamp_wall_blockers_eliminate_bleed_behind_walls_and_preserve_street_pools`: verifies street pools/gleam, back-wall/interior zero bleed, thin walls, axis-aligned rays, oblique recess incidence (`cos = 0.5` at `0.40 m` recess depth on all four wall faces `+Z/-Z/+X/-X` using perpendicular wall depth), deep/penumbra/grazing recesses, low-lamp interior floor blocking, seed-42 forge lamps, and `MAX_WALL_BLOCKERS` capping.
- `masonry::tests::soak_populates_plaza_seam_and_wall_blockers_and_skips_steady_state`: verifies plaza/blocker sync and asserts `0` heap allocations on steady-state `masonry::soak` frames via `crate::heap::count()`.
- `masonry::tests::cobble_seam_and_wall_occlusion_shader_contracts_match_rust`: verifies WGSL/WESL constants and helper signatures in `masonry.wesl` and `gleam.wgsl` match the Rust mirrors.

## Callers checked

- `live::RegionPlugin` (`crates/elnath_client/src/live.rs`) schedules `masonry::soak` in `Update` after `atmosphere::ease`; exercised across existing `live::*`, `atmosphere::*`, and `masonry::tests::soak_*` unit tests.
- `scenery::spawn` (`crates/elnath_client/src/scenery.rs`) spawns `Stuff::Cobble` (`lane`, `setts`) plaza slabs, plaza rings, and road slabs as `RegionVisual` entities; directly invoked on seed 42 in `cobble_inner_plaza_seam_aligns_actual_generated_ring_and_border_vertices` and verified against `detect_plaza` and `Valley::houses`.
- `paint::register` (`crates/elnath_client/src/paint.rs`) includes `gleam.wgsl` alongside `forward.wesl` for water reflections; `lamplight(...)` signature and unoccluded water path in `gleam.wgsl` remain intact and verified by `cobble_seam_and_wall_occlusion_shader_contracts_match_rust`.
- `horizon::match_sky` (`crates/elnath_client/src/horizon.rs`) updates `Weathered.air` through `masonry::refresh`; exercised by existing `horizon::*` unit tests.

## Performance and good coding practices pass

- **Zero extra shadow-map passes and verified zero steady-state CPU allocations:** `masonry::soak` skips steady-state frames via change detection and records `0` heap allocations per steady-state frame (directly asserted via `crate::heap::count()` in `soak_populates_plaza_seam_and_wall_blockers_and_skips_steady_state`). During infrequent region-load, weather-change, or material-change setup frames, `detect_plaza` does not allocate and `pack_wall_blockers` writes directly into fixed `[Vec4; 16]` stack arrays for up to 16 buildings (allocating a temporary sort `Vec` only if a region has more than 16 buildings), while `masonry::refresh` allocates a short `Vec<AssetId<Masonry>>` to collect stale material handles before mutating them.
- **Unified concentric plaza UV/TBN field and single clustered-light pass in `masonry.wesl`:** `align_cobble_uv` applies one continuous `cobble_plaza_tiles(outer_h)` concentric field across both the inner ring inlay and outer border strip (eliminating the `r = 2.40 m` tile-count discontinuity) and eases entering road aprons into straight street courses over `2.4 m`; the fragment shader strips wall-occluded Bevy PBR `point_light` bleed and accumulates occluded post-grade amber pools and wet-cobble GGX highlights in one loop with 2D XZ bounding-box pre-rejection and early exit at `vis <= 0.001`. Recess exemption in `gleam.wgsl::wall_blocker_visibility` projects ray travel onto the exit wall's outward normal (perpendicular wall depth) so shallow street-facing recesses stay lit at oblique incidence without leaking light into interior floors or back walls.
- **Presentation-only boundary:** `masonry.rs`, `masonry.wesl`, and `gleam.wgsl` never write to `Journal`, `RegionJournal`, `Simulation`, saves, or replay digests. All new constants carry unit suffixes (`_M`).
- **GPU frame-time delta:** `unknown` (no Vulkan GPU timing run executed in this slice).

## Limitations

- CPU-only verification: no hidden Vulkan GPU capture (`--smoke`, `--qa-suite`, `--render-qa`, `--motion-qa`) and no human playtest were run on this slice; shader compilation on Vulkan and visual inspection of cobble course transitions, oblique wall recesses, corner penumbrae, and wet-cobble highlights in motion remain to be checked on the RTX 2080 Ti gate during rollup.
- Shared indexes (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were intentionally left untouched per disjoint slice ownership for the rollup integrator to regenerate and update.
