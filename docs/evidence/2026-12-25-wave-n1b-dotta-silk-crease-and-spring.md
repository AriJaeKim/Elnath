# Wave N1-B: Silk Crease Lines, Hull Normal Push Hardening, Critically Damped Springs & 3-Pendulum Short Cord

- Date: 2026-12-25 JST
- Tested commit: `d6b794eddaea42142ae0b7c77267113b18806730`
- Base: `origin/main` at `0b47ded6254dae62207f23942388bd08c488e44c`
- Host: Windows 11 x64, CPU debug profile (`CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `--test-threads=4`)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0, 0 warnings) | 0 | 0 |
| `cargo test --locked -p elnath_client -- --test-threads=4` (`src/main.rs` unit tests) | 631 | 0 | 6 (3 release benchmarks/profiles, 2 Vulkan+VRM crowd tests, 1 local audio sink test) |
| `cargo test --locked -p elnath_client -- --test-threads=4` (`tests/motion_qa.rs`) | 2 | 0 | 8 (requires Vulkan and a desktop session) |
| `cargo test --locked -p elnath_client -- --test-threads=4` (`tests/qa_suite.rs`) | 0 | 0 | 3 (requires Vulkan, desktop session, and bundled VRM) |
| `cargo test --locked -p elnath_client -- --test-threads=4` (`tests/render_qa.rs`) | 0 | 0 | 4 (requires Vulkan, desktop session, and bundled VRM) |
| `python -I -B tools/audit_shaders.py` | pass (exit 0; 9 shaders, 0 errors, 0 warnings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 42 assets, 896 crates, 0 errors) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `git diff --check` | pass (exit 0) | 0 | 0 |

Combined `cargo test --locked -p elnath_client -- --test-threads=4` totals: **633 passed, 0 failed, 21 ignored**.

### Blind-review fixes verified (Astra 6.3)

1. **P1 (`crates/elnath_client/src/silk.rs`):** Replaced panicking `contains_attribute`, `attribute`, and `insert_attribute` calls in `dress` and `bake_hull_normals` with fallible `try_contains_attribute`, `try_attribute`, and `try_insert_attribute` (guarded by `needs_hull_normal_bake`), so meshes already extracted to `RenderWorld` or missing CPU position/normal attributes never panic and fall back cleanly to vertex normals. Verified by `silk::tests::hull_normal_bake_handles_extracted_and_missing_attribute_meshes_without_panicking`.
2. **P2 (`crates/elnath_client/src/silk.wesl`):** Captured `rest_local_normal` prior to morph targets and added `hull_push_direction(rest_n, n, posed_hull)` to parallel-transport the baked rest-pose smooth miter normal along the minimum-arc rotation from `rest_n` to the morphed/regionally deformed normal `n`, fading smoothly back to `n` past 60 deg (`smoothstep(0.0, 0.5, c)`) and falling back cleanly on degenerate/inverted inputs. Verified by `silk::tests::hull_push_direction_preserves_morphed_and_deformed_normals` and `tools/audit_shaders.py`.
3. **P2 (`crates/elnath_client/src/sway.rs`):** Clarified doc comments and tests to state the exact critically damped property: strictly monotonic zero-overshoot from rest toward a fixed target, and bounded non-oscillatory response (at most one target crossing) when retargeted with retained velocity. Verified by `sway::tests::critically_damped_spring_retargeting_is_bounded_non_oscillatory_and_stable` across `dt = 0.0`, `1/60`, `0.25`, `1.0`, `10.0`, and `1e6`.
4. **P2 (Evidence privacy):** Scrubbed hostnames and local paths from this evidence record; `python -I -B tools/audit_privacy.py` reports 0 findings across tracked files.

### New & updated unit tests verified

In `crates/elnath_client/src/silk.rs` (41 `silk::tests::*` total passed):
- `silk::tests::crease_line_defaults_exclude_faces_hair_eyes_and_skin`
- `silk::tests::surface_crease_shader_is_uniform_guarded_bounded_and_distance_faded`
- `silk::tests::deduplicated_hull_normals_weld_seams_resist_skew_and_stay_unit_outward`
- `silk::tests::hull_push_width_stays_within_one_to_three_pixels_and_world_cap`
- `silk::tests::hull_normal_bake_handles_extracted_and_missing_attribute_meshes_without_panicking`
- `silk::tests::hull_push_direction_preserves_morphed_and_deformed_normals`

In `crates/elnath_client/src/sway.rs` (11 `sway::tests::*` total passed):
- `sway::tests::critically_damped_spring_converges_monotonically_from_rest_without_overshoot`
- `sway::tests::critically_damped_spring_is_stable_across_dt_spikes_and_non_finite_inputs`
- `sway::tests::critically_damped_spring_retargeting_is_bounded_non_oscillatory_and_stable`
- `sway::tests::damped_sway_wires_into_swing_smoothly_while_preserving_undamped_sway`
- `sway::tests::short_cord_preserves_link_lengths_and_energy_bounds_across_dt_spikes`

## Performance & Good Coding Practices Pass

- **Zero hot-path heap allocations:** `CriticallyDampedSpring`, `CriticallyDampedSpring3`, `DampedSway`, `ShortCord3`, and `sway::swing` use stack-only fixed arrays (`[Vec3; 3]`, `[f32; 3]`) and zero per-frame allocations. `bake_hull_normals` runs at most once per unique mesh during `dress` (skipping `Assets<Mesh>::get_mut` when already baked, extracted, or missing attributes) and uses a stack-allocated unique-normal bucket buffer (`[Vec3; 16]`).
- **Zero uniform bloat:** `Silk::crease_strength` (offset 60) and `Silk::crease_threshold` (offset 76) pack into the existing std140 tail padding after `rim_fill` and `rim_key`, preserving the exact 192-byte GPU uniform size (`silk_uniform_size_is_unchanged_by_style_and_wetness`).
- **Zero fragment cost on excluded surfaces:** `surface_crease` early-returns on uniform `silk.crease_strength <= 0.0` before calling `fwidth`, leaving faces, hair, eyes, lashes, skin, tights, and opt-out materials untouched.
- **Single simulation authority:** All changes are client-side presentation only (`elnath_client`); `elnath_sim` / `Journal` replay digests are untouched.
- **GPU frame timing:** Not measured on Vulkan in this CPU-only slice run; see Limitations.

## Callers checked

- `crates/elnath_client/src/silk.rs` (`dress`, `Silk::specialize`, `restyle`, `soak`): exercised via all 41 `silk::tests::*` tests, `fitting::tests::*`, `mesh_lod::tests::*`, `secondary::render::tests::*`, and `secondary::soft_tissue::tests::*`. `InkHull` preserves its shared `Mesh3d` handle so `mesh_lod` and `soft_tissue` remain coupled.
- `crates/elnath_client/src/sway.rs` (`Sway`, `Hold`, `swing`): exercised via all 11 `sway::tests::*`, `atmosphere::tests::hanging_lanterns_clear_their_posts_walls_and_heads`, `garden::tests::*`, and `street::tests::banners_swing_downwind_and_stay_clear`. Existing `(Sway, Transform)` callers remain bit-for-bit backward-compatible; `DampedSway` is wired opt-in into `sway::swing`. `ShortCord3` is a standalone presentation helper ready for future porch lantern/tassel/coat-cord callers.

## Limitations

- Hidden Vulkan GPU tests (`motion_qa`, `qa_suite`, `render_qa`, `mesh_lod` crowd tests) and release micro-benchmarks were not run in this CPU verification pass; no GPU frame timing or visual captures were produced, and no human visual playtest was performed.
- Shared hub docs (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were intentionally not modified per disjoint slice ownership and remain for the rollup integrator to regenerate and sync.
