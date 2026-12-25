# Wave Q1-B: Zero-Alloc Leaks, Curb Bug, Footprint Tri-Cut & WCAG UI

- Date: 2026-12-25 JST
- Tested commit: `78411d66e83f7580fe07b7710daeae53faec2bb5` (P2 review follow-up over `e368caebc086768e7b190e63cebd468853c1aa9a`)
- Base: `origin/main` at `c6ac2ba34b282cd62fd3beaa3475e10229bb1970`
- Branch: `feat/wave-q1b-zero-alloc-curb-wcag`
- Host: Windows x86_64 CPU-only test profile (`RUSTC_WRAPPER=""` / `--config 'build.rustc-wrapper=""'`, `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

## Summary of Changes

1. **Zero-allocation hot paths (`0` steady-state & updating heap allocs):**
   - `crates/elnath_client/src/paint.rs`: Reused `Local<Vec<AssetId<Paint>>>` scratch buffer and `Local<Option<u32>>` wet-bits gate in `paint::soak` (`!materials.is_changed()` skip when unchanged; zero heap allocations across both steady-state and continuous wet-transition frames while still catching newly streamed `Paint::WATER` assets).
   - `crates/elnath_client/src/stamina.rs`: Replaced per-frame Fluent `tr!` / `speech.label` formatting in `stamina::refresh` with `Local<RefreshCache>` caching locale templates on `Speech::last_changed()`, integer dirty-checking `(current, low)`, pre-reserved `Text` buffers, and in-place `clear()` + `write!` / `push_str` updates (`0` heap allocations on steady-state and regenerating frames).
   - `crates/elnath_client/src/practice.rs`: Replaced per-frame `Bout::readout` heap allocations in `practice::refresh` with `ReadoutKey` / `LastLine` dirty-checking and `Local<ReadoutCache>` caching locale templates on `Speech::last_changed()`, writing only dirty rows in place into pre-reserved `Text` buffers (`0` heap allocations on steady-state and updating frames, including hide/re-show transitions).
2. **`0.045 m` curb airborne bug fix:**
   - `crates/elnath_client/src/secondary.rs`: Added `Paving` ground-height resolution (`ground_height`) to `secondary::solo` and `secondary::replicated`, plus `CURB_STEP_TOLERANCE_M = 0.06` and `TAKEOFF_SPEED_MPS = 3.0` hysteresis in `Response::sample` so stepping onto, walking across, or stepping off `0.045 m` curbs (`~2.7 m/s` single-tick step velocity) stays grounded without false airborne transitions or takeoff/landing impulses, while real jumps (`0.075 m`, `4.5 m/s`) and drops (`>= 0.08 m`) still enter airborne dynamics.
   - `crates/elnath_client/src/locomotion.rs`: Updated `Gait::advance` airborne hysteresis thresholds (`AIRBORNE_ENTER_M = 0.08`, `AIRBORNE_TAKEOFF_M = 0.06`, `AIRBORNE_TAKEOFF_MPS = 3.0`, `AIRBORNE_STAY_M = 0.055`) to tolerate `0.045 m` curbs plus capsule skin while preserving jump takeoff/apex/landing continuity, using inclusive `clearance_m >= AIRBORNE_ENTER_M` so exact `80 mm` (`0.08 m`) descending drops enter airborne consistently with `secondary.rs`.
3. **`Footprint` mesh reduction (`1,024` / `512` tris -> `16` tris):**
   - `crates/elnath_client/src/locomotion.rs`: Replaced `Plane3d::default().mesh().size(2., 2.).subdivisions(15).build()` in `ContactShadow::from_world` with `footprint_mesh()`, a 16-triangle radial disk fan (1 center + 16 unit-circle rim vertices, `+Y` normals, CCW winding, `[0, 1]` UVs, and `contact_tone` vertex colors) with zero `.unwrap()` calls.
4. **WCAG 2.1 AA contrast & minimum HUD font size (`>= 13.0 px`):**
   - `crates/elnath_client/src/hud.rs`: Adjusted `MUTED` to `srgb_u8(136, 142, 166)` (`5.43:1` on `DIM_INK`), `DIM_SELECT_BG` to `srgb_u8(96, 102, 124)` (`3.10:1` vs `DIM_INK`, `3.27:1` vs `INK`), and `DIM_SELECT_FG` to `srgb_u8(244, 247, 255)` (`5.31:1` on `DIM_SELECT_BG`). Raised `Fit::SMALLEST` from `8.0 px` to `13.0 px`, clamped `hud::row` minimum font size to `>= 13.0 px`, updated `Field::Position`/`Field::Clock`/`Field::Bond` to `13.0 px`, widened the 9-sliced clock plate from `230 px` to `308 px` (flush with the region plate above and `82 px` clear of the F1 help card) with `CLOCK_ROW_WIDTH_PX = 216` so every `TimeOfDay x Weather` label in `en-US` and `ja-JP` renders at `13.0 px` with zero truncation, and added zero-alloc in-place ASCII ellipsis fallback in `hud::fit` when extreme strings still exceed plate width at `13.0 px`.
   - `crates/elnath_client/src/customizer.rs`: Named `ACTIVE_ROW_BG` (`srgb_u8(36, 39, 55)`) and added WCAG 2.1 AA contrast tests across all row/header pairs.
   - `crates/elnath_client/src/stamina.rs`: Adjusted `SPENT` to `srgb_u8(255, 142, 110)`, replaced translucent track background with opaque `TRACK = srgb_u8(44, 48, 64)`, and raised `RESTING_ALPHA` from `0.55` to `0.72` so all full and resting fill states exceed `3.0:1` non-text AA contrast (both sRGB and linear compositing, `>= 3.74:1` worst case vs `TRACK` and `>= 4.78:1` vs `INK`).
   - `crates/elnath_client/src/practice.rs`: Widened `practice::board` from `292 px` (`left: 650 px`, row width `262 px`) to `324 px` (`left: 616 px`, row width `296 px`) so `13.0 px` key hints render untruncated while remaining clear of all neighbouring HUD panels.

## Commands (on `78411d66e83f7580fe07b7710daeae53faec2bb5`)

| Command | Passed | Failed | Ignored / Notes |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client hud -- --test-threads=4` | 17 | 0 | 0 (619 filtered out; includes new `clock_row_fits_every_time_and_weather_in_all_locales_without_truncation`) |
| `cargo test --locked -p elnath_client --bin elnath_client locomotion -- --test-threads=4` | 60 | 0 | 0 (576 filtered out; includes new `descending_drop_airborne_threshold_is_inclusive_at_80mm`) |
| `cargo test --locked -p elnath_client --bin elnath_client stamina::tests::the_bar_stays_on_its_plate_and_clear_of_the_others -- --test-threads=4` | 1 | 0 | 0 (635 filtered out) |
| `cargo test --locked -p elnath_client --bin elnath_client secondary::tests::curb_step_045m_stays_grounded_while_real_jump_and_drop_enter_airborne -- --test-threads=4` | 1 | 0 | 0 (635 filtered out) |
| `python -I -B tools/lint_hotpaths.py` | pass (0 new findings) | 0 | 177 total findings vs 179 baseline (`-2` `.unwrap()` removed in `locomotion.rs`) |
| `python -I -B tools/audit_privacy.py` | pass (0 findings) | 0 | Verified after Commit 2 |

Prior full-crate verification on `e368caebc086768e7b190e63cebd468853c1aa9a`: `cargo test --locked -p elnath_client -- --test-threads=4` passed `630` (`628` unit + `2` `motion_qa`), `0` failed, `21` ignored (`6` unit timing/GPU + `8` `motion_qa` Vulkan + `3` `qa_suite` Vulkan + `4` `render_qa` Vulkan).

## Callers Checked

- `paint::soak`: Exercised via `paint::tests::rain_rings_streamed_water_and_clear_skies_calm_it` and `paint::tests::steady_state_and_wet_transition_soak_allocate_zero_heap`.
- `stamina::refresh`, `stamina::spawn`, `stamina::tone`: Exercised via `stamina::tests::*` (including `three_dodges_empty_the_bar_and_it_climbs_back` and `the_bar_stays_on_its_plate_and_clear_of_the_others`) and `stamina::wave_q1b_tests::{steady_state_and_updating_stamina_refresh_allocate_zero_heap, stamina_palette_meets_wcag_aa_contrast}`.
- `practice::refresh`, `practice::board`, `Bout::readout_key`: Exercised via `practice::tests::*` (including `keys_strike_and_guard_in_the_live_client_and_leave_replay_unchanged`) and `practice::wave_q1b_tests::steady_state_and_updating_practice_refresh_allocate_zero_heap`.
- `secondary::solo`, `secondary::replicated`, `Response::sample`, `locomotion::Gait::advance`: Exercised via `secondary::tests::curb_step_045m_stays_grounded_while_real_jump_and_drop_enter_airborne`, `locomotion::tests::{descending_drop_airborne_threshold_is_inclusive_at_80mm, takeoff_apex_landing_and_recovery_are_bounded}`, and all `locomotion::gait_continuity::*` tests.
- `locomotion::ContactShadow::from_world`, `locomotion::footprint_mesh`: Exercised via `locomotion::tests::{footprint_mesh_has_16_tris_and_valid_attributes, contact_blob_has_a_darker_core_inside_the_same_feather, fitted_soles_and_shadows_meet_the_paving}`.
- `hud::fit`, `hud::row`, `hud::spawn`, `hud::plate_with`, `customizer::edit`: Exercised via `hud::tests::{clock_row_fits_every_time_and_weather_in_all_locales_without_truncation, hud_palette_and_minimum_font_size_meet_wcag_aa, longest_labels_stay_clear_of_their_neighbours, the_open_help_card_stays_clear_of_a_crowded_hud, rows_shrink_by_character_and_keep_a_floor, steady_state_hud_refresh_does_zero_allocations_and_zero_redundant_rewrites}` and `customizer::tests::{customizer_row_and_header_colors_meet_wcag_aa, inactive_rows_are_dimmed_for_yura_and_active_for_aster_and_partial_rigs, ...}`.

## Limitations

- **No Vulkan GPU render/capture run or human playtest** was performed in this slice (CPU-only tests; the 15 Vulkan integration tests in `motion_qa`/`qa_suite`/`render_qa` and 6 unit timing/GPU tests remain ignored for the wave rollup GPU gate).
- **Shared docs intentionally deferred to rollup:** `docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, and `docs/BACKLOG.md` were left untouched per strict disjoint file ownership.
