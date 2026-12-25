# Live-Wiring Slice 2C: Tea Plots & Hydrology

- Date: 2026-12-26 JST
- Tested commit: `51f3fe37f97f640165aad13f56088ccdf207d84d`
- Base: `origin/main` at `776ebc2cfa56fbdc36b3ea037d600c6701f27c30` merged (`--no-ff`) with `origin/feat/wire-s0-sim-seam` at `a83ecfdee72ab031c1b2eeb06fb153bf6af81358`
- Host: Windows x86_64, CPU debug/test profile (headless, no GPU)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -j 2 -p elnath_core -p elnath_sim -p elnath_worldgen -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_sim --test plots --test living_seam` | 11 (`plots`: 6, `living_seam`: 5) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_worldgen --test zero_drift` | 4 | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- panels::plots` | 4 | 0 | 0 (861 filtered out by `panels::plots` filter) |
| `python -I -B tools/audit_locales.py` | pass (exit 0; 24 keys per locale in `plots.*.ftl`, 0 errors) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `git diff --check` | pass (exit 0) | 0 | 0 |

## Hydrology Bake Latency Measurement

- Measured `HydrologyBake::bake_region` on a generated 65x65 region (`seed = 8`, `[0, 0]`): **`7.411 ms`** on Commit 1 (`51f3fe37f97f640165aad13f56088ccdf207d84d`, unoptimized debug build; prior debug run observed `3.374 ms`).
- Assessment: stays comfortably under the `16.6 ms` (60 FPS) frame budget even in an unoptimized debug build, and runs lazily inside an unsaved `OnceLock` cache on first use so untouched rev-0 regions pay `0 ms`. Region-prep warming is optional and not required to avoid frame hitches.

## Callers checked

- `crates/elnath_sim/src/simulation/plots.rs`, `simulation.rs`, `living.rs`, `step.rs`: exercised via `crates/elnath_sim/tests/plots.rs` (6 tests: `planted_tea_matures_at_the_same_day_active_and_dormant`, `only_the_owner_harvests`, `plot_sites_are_stable_across_restore`, `hydrology_never_enters_a_save`, `harvest_with_a_full_pack_keeps_the_crop`, `hydrology_bake_region_timing_and_prune_flow`) and `crates/elnath_sim/tests/living_seam.rs` (5 tests confirming rev-0 byte-identical legacy checkpoints, zero bytes added on rev-0, `NOT_YET_IMPLEMENTED` gating at `living_rev == 0`, and `EncodedDelta == RegionDelta` parity).
- `crates/elnath_worldgen`: exercised via `cargo test --locked -j 2 -p elnath_worldgen --test zero_drift` (4 passed), confirming `HydrologyBake` never alters `Shore`, terrain heights, navigation, or region hashes.
- `crates/elnath_client/src/live/panels/plots.rs` and `assets/locales/panels/plots.{en-US,ja-JP}.ftl`: exercised via 4 `panels::plots` client unit tests (toggle open/close, en-US and ja-JP localization parity without unformatted placeholders, planted plot owner/cultivar/stage/moisture/mulch/shade rendering, `QueuedIntent` -> `RegionJournal` submission with zero client-side sim mutation, and studio suppression) plus `tools/audit_locales.py`.

## Performance & Good Coding Practices Pass

- **Performance:** `HydrologyBake` and derived `PlotSite` records live in an unsaved `OnceLock` cache (`RegionSurface::hydrology`), initialized lazily only on first plot query or midnight with planted plots; untouched regions do zero hydrology work. `plots::midnight` early-exits before touching the cache whenever `plots.is_empty()`. All siting, flow accumulation, distance (`i128` squared distance), and rainfall math are pure integer with zero floats and zero wall-clock reads.
- **Good coding practices:** `Plots` enforces `#[serde(deny_unknown_fields)]`, omits empty maps via `skip_serializing_if` (0 bytes on rev-0), validates strict 1:1 `plots`/`owners` key parity and `last_updated_day <= day` in `Plots::valid`, resolves simultaneous same-tick `Plant` claims deterministically by actor slot order, and clears `encoded.living` on mutation so cached `EncodedDelta` stays exact. `PlotsView` serializes all fields unconditionally for positional `postcard` compatibility. Client panel code reads simulation state only and submits `RegionIntent::TendPlot` exclusively via `QueuedIntent`.

## G4 Harvest Output Note & Limitations

- **Pending G4 `ItemKind::TeaLeaf`:** `elnath_core::ItemKind` does not yet define a `TeaLeaf` variant (intentionally out of scope for Slice 2C). `PlotAction::Harvest` already enforces owner-only access, reach (`2_500 mm`), maturity (`GrowthStage::is_harvestable()`), and inventory capacity (`!inventory.is_full()`), rejecting a full pack while keeping the crop intact, and resets the plot cleanly via `TeaPlot::harvest(day)` when the pack has room. Inserting harvested tea-leaf items into the owner's inventory will follow when G4 adds `ItemKind::TeaLeaf`.
- **Headless CPU verification only:** All checks were CPU-only headless test runs; no GPU renderer capture or human playtest was performed.
- **Index docs:** Workspace index refreshes (`docs/FEATURE_CATALOG.md`, `docs/ARCHITECTURE_MAP.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) are left to the wave rollup integrator.
