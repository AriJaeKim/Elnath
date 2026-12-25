# Live-Wiring Slice 1B: Mastery Crafting

- Date: 2026-12-26 JST
- Tested commit: `fa1c745b70d0ac71ac4039b57a7e0df4afcc4d23`
- Base: `origin/main` at `66dfda26307ff2d432a1ab8a667c44a36a060646` merged with `origin/feat/wire-s0-sim-seam` (`a83ecfdee72ab031c1b2eeb06fb153bf6af81358`) at `029ab47bd5cc9c6f73013be8a93bd230c7505128`
- Host: Windows x86_64, CPU debug/test profile (headless, no GPU)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_sim -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_sim --test mastery_craft --test crafting --test living_seam` | 27 (`crafting`: 16, `living_seam`: 5, `mastery_craft`: 6) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_sim --lib` | 239 | 0 | 2 (`#[ignore]` release-only million-sweep & multi-day checks; run on identical tree before commit) |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- panels::craft --test-threads=4` | 5 | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- dialogue::tests --test-threads=4` | 14 | 0 | 0 (run on identical tree before commit) |
| `python -I -B tools/audit_locales.py` | pass (exit 0; 29 `craft` keys per locale, 0 errors) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |

## Callers checked

- `crates/elnath_sim/src/simulation/mastery.rs`, `check.rs`, `step.rs`, and `crates/elnath_sim/src/craft.rs`: exercised by `mastery_craft` (all 6 acceptance tests: `a_mastered_blade_beats_quick_craft_quality`, `cancel_disconnect_and_walkaway_keep_all_inputs`, `inputs_cannot_be_swapped_mid_session`, `full_pack_finish_neither_loses_nor_duplicates_items`, `session_resumes_exactly_after_save_and_restore`, `legacy_craft_output_is_unchanged`), `crafting` (16/16), `living_seam` (5/5), and `elnath_sim --lib` (239/239).
- Registry crafting disciplines exercised end-to-end through `CraftAction`: **Foraging** (`RECIPE_POT`, `RECIPE_WAYFARER_RATION`), **Smithing** (`RECIPE_BLADE`), and **Alchemy** (`RECIPE_HERBAL_TONIC`).
- `crates/elnath_client/src/live/panels/craft.rs` and `assets/locales/panels/craft.{en-US,ja-JP}.ftl`: exercised by `panels::craft` (5/5 tests covering direct `MasteryView` preview/progress/window readouts, `QueuedIntent` button submission for `Start`/`Work`/`Refine`/`Temper`/`Finish`/`Cancel`, zero-heap-allocation steady-state and updating refresh, WCAG 2.1 AA contrast, HUD plate non-overlap in `en-US` and `ja-JP`, and staged QA skip) plus `dialogue::tests` (14/14) and `tools/audit_locales.py`.

## Performance & Good Coding Practices Pass

- **Performance:** `mastery::tick` and input-slot lookup (`find_input_slots`) use stack-only fixed arrays with zero heap allocations and pure-integer math. The client `panels::craft::refresh` system caches all Fluent templates and labels in `RefreshCache` and reuses existing `Text` buffers in place, verified at 0 heap allocations on both steady-state and state-transitioning frames via `crate::heap::count()`.
- **Good coding practices:** Rev-0 (`living_rev == 0`) continues to refuse `CraftAction` with `NOT_YET_IMPLEMENTED`, preserving all legacy checkpoints and rev-0 tests unchanged. Plain `RegionIntent::Craft(kind)` remains untouched and is never routed through `quick_craft`. `MasteryView` serializes all fields unconditionally for `postcard` / JSON parity, and the client panel calculates no crafting formulas—reading progress, `quality_preview`, `purity_preview`, and process window tags directly from `MasteryView`. Bevy 0.20 non-deprecated `PointerClick`, `Hovered`, and `Pressed` APIs are used with zero compiler or Clippy warnings under `-D warnings`.

## Limitations

- All checks were CPU-only headless test runs; no GPU renderer run or human playtest was performed.
- Live play activation of `living_rev = 1` across `Atlas` regions depends on `Wire 1A` (`atlas.rs` / `persist.rs` `living_rev` propagation) and `N0` rollup; tests in this slice opt regions in via `Simulation::enable_living()` or resealed saves.
- Workspace documentation indexes (`docs/FEATURE_CATALOG.md`, `docs/ARCHITECTURE_MAP.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) are intentionally left to the wave rollup per slice ownership rules.
