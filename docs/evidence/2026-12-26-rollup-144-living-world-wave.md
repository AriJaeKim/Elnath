# Rollup PR #144: Living-World Live-Wiring Wave (`S0`, `N0`, `1A`, `1B`, `2A`, `2C`, `3B`, `Wire P2-C`)

- Date: 2026-12-26 JST
- Tested commit: `318bfb4b4572e1fc02304208b0b4632214ea698f` (byte-identical `crates/`, `assets/`, `tools/`, `README.md`, `docs/{FEATURE_CATALOG,SYSTEMS,BACKLOG,ARCHITECTURE_MAP}.md` to final PR HEAD; final commit updates only this evidence file; full 1,739-test workspace run was executed on prior code commit `61c543975330d16cd6ddf4e214fb38ffea52fdec` with zero changes to `elnath_core`, `elnath_worldgen`, `elnath_sim`, or `elnath_net` since then, and all affected client tests, workspace clippy, rustfmt, provenance, and Python tool tests were re-run directly on `318bfb4b4572e1fc02304208b0b4632214ea698f`)
- Base: `origin/main` at `776ebc2cfa56fbdc36b3ea037d600c6701f27c30`
- Host: Windows x86_64, CPU-only debug/test profile (`-j 2`, headless, no GPU)

## Constituent Accepted Slices (`--no-ff` in order)

1. `origin/feat/wire-s0-sim-seam` (`a83ecfdee72ab031c1b2eeb06fb153bf6af81358`) — [slice evidence](2026-12-26-wire-s0-sim-seam.md)
2. `origin/feat/wire-n0-net-seam` (`f42a0c21c521b892aed7704996bcfd3823a80511`) — [slice evidence](2026-12-26-wire-n0-net-seam.md)
3. `origin/feat/wire-1a-classes-and-focus` (`5d0f802c9559eb688c705abfcc217d5439c054c5`) — [slice evidence](2026-12-26-wire-1a-classes-and-focus.md)
4. `origin/feat/wire-1b-mastery-crafting` (`80b9c42bfd29803f1ff3b7b2c51073a76315a3a3`) — [slice evidence](2026-12-26-wire-1b-mastery-crafting.md)
5. `origin/feat/wire-2a-pve-melee` (`cad993ed8bc074fc2db938a6b61201a88f5ed12e`) — [slice evidence](2026-12-26-wire-2a-pve-melee.md)
6. `origin/feat/wire-2c-tea-plots-and-hydrology` (`7b368fef7bf03c2fd5e829eec930242da0ac0b1e`) — [slice evidence](2026-12-26-wire-2c-tea-plots-and-hydrology.md)
7. `origin/feat/wire-3b-civics-arcs-broadsheets` (`90d22dd2e025d1782c9faec25c3c559691641f9f`) — [slice evidence](2026-12-26-wire-3b-civics-arcs-broadsheets.md)
8. `origin/feat/wire-p2c-cones-and-svf-gi` (`360ae77d72fa3a0be0cc588bb735e8123df33b45`) — [slice evidence](2026-12-26-wire-p2c-cones-and-svf-gi.md)

## Integration & Review Polish Applied

1. **Protocol 11 → 12 pins:** Updated `0x454C_4E41_5448_000B` → `0x454C_4E41_5448_000C` and Protocol 11 → 12 references in `README.md`, `docs/SYSTEMS.md`, `docs/FEATURE_CATALOG.md`, and `tools/test_audit_save_compat.py`; updated `crates/elnath_net/tests/mastery_wire.rs` and `crates/elnath_net/tests/net_perf.rs` (`OwnerState` +5 B/state = +40 B across 8 states for `MasteryView` preview/progress/window fields and `PlotsView::owners`; atlas and seat save pins unchanged).
2. **Wire 2C keybinding & owner bounds:** Rebound `live/panels/plots.rs` toggle from `KeyCode::KeyP` (collision with `focus.rs`) → `KeyCode::KeyT` → `KeyCode::KeyY` (verified zero collisions across `crates/elnath_client/src` and `assets/locales/`, avoiding `tea.rs`/`input.rs` `TeaBreak` on `KeyT`; updated `plots.{en-US,ja-JP}.ftl` and `panels::plots` tests) and updated `Plots::valid(actors, day)` in `plots.rs` and `living.rs` to reject `usize::from(owner) >= actors` (with new regression test `plots_valid_rejects_out_of_range_owner_slot`).
3. **Wire 1B P2/P3 polish:** Added `CraftSession::previews` in `elnath_core` so `simulation/mastery.rs` replays `valid()` once instead of twice for `quality_preview`/`purity_preview`; rejected non-`Catalyst::None` in `CraftStep::Start` until catalyst inventory costs exist; added `bevy::ui_widgets::Button` to Start and active step buttons in `live/panels/craft.rs` so `ButtonPlugin` manages `Pressed` styling (`BUTTON_PRESSED_BG` + `hud::INK` label) at runtime, removed the `Added<Pressed>` `queue_step` loop so a click submits only once via `on_step_click` (`PointerButton::Primary`), updated `panels::craft` tests to drive `ButtonPlugin` with `PointerPress`/`PointerClick`/`PointerRelease`, and fixed `craft-btn-temper` to `Yakimodoshi` in `assets/locales/panels/craft.ja-JP.ftl`.
4. **Wire P2-C P2 polish:** Stored rest-position `shelter_gain: f32` once on `GaslampCone` (from spawn/`Sway.rest`) in `cone.rs` and `atmosphere.rs` so swaying lanterns never trigger per-frame uniform re-uploads; removed unused `LocalGiBalance`/`update_local_gi` and duplicate `init_resource::<PlazaSvfGi>()` while keeping `PlazaSvfGi` live for gaslamp shelter gain.
5. **Cross-slice test & CI reconciliation:** Updated `dialogue.rs` test variable extraction for `_`/`-` Fluent identifiers (`$shade_state`), replaced pre-1A `living_rev` JSON splices in `combat.rs`, `craft.rs`, `civics.rs`, `melee.rs`, and `plots.rs` tests with direct `atlas.enable_living()`, updated `mastery_craft.rs` assertions for Slice 1A's `living_rev >= 1` gather/craft discipline XP awards, refreshed all 10 SHA-256 hashes in `assets/PROVENANCE.json` for `assets/locales/panels/{civics,combat,craft,focus,plots}.{en-US,ja-JP}.ftl`, and updated `tools/test_audit_locales.py` panel key count assertions (`16 -> 144` total and per-panel counts).
6. **Index freshness & docs parity:** Regenerated `docs/ARCHITECTURE_MAP.md` and reconciled `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, and `docs/BACKLOG.md` so live-wired status (`specialization.rs`, `craft_session.rs`, PvE `combat.rs`, `civics`, `PlazaSvfGi`, analytic `GaslampCone`, Protocol 12, Gate 0B 4/6 intents, 5 live panels / 3 stubs, `UseSkill` stamina spend, `[Y]` plots key, and `combat_intensity = 0` scope) is consistent across all references.

## Commands

### Re-verified on Commit 1 (`318bfb4b4572e1fc02304208b0b4632214ea698f`) and Commit 2 (final HEAD)

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -j 2 --workspace --all-targets -- -D warnings` | pass (exit 0, 0 warnings) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- panels::craft panels::plots dialogue::` | 23 | 0 | 857 filtered |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 58 assets, 898 crates, 0 errors) | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0; 248 base + 144 panel keys/locale) | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_*.py"` (all stdlib tool tests matching CI) | 393 | 0 | `tools/test_textures.py` (requires optional Pillow; excluded in `.github/workflows/ci.yml`) |
| `python -I -B -m unittest discover -s tools -p "test_audit_locales.py"` | 23 | 0 | 0 |
| `python -I -B tools/audit_save_compat.py --check-repo --save-json crates/elnath_sim/tests/fixtures/248fc13-region.json --save-json crates/elnath_sim/tests/fixtures/248fc13-atlas.json` | pass (exit 0; Protocol 12 `0x454C4E415448000C`) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | pass (exit 0; 11 shaders, 0 errors, 0 warnings) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0; current on final HEAD) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0; on final HEAD) | 0 | 0 |

### Full Workspace Rust Baseline (`61c543975330d16cd6ddf4e214fb38ffea52fdec`; `elnath_core`, `elnath_worldgen`, `elnath_sim`, and `elnath_net` unchanged in `318bfb4b4572e1fc02304208b0b4632214ea698f`)

| Crate | Targets | Passed | Failed | Ignored |
|---|---:|---:|---:|---:|
| `elnath_core` | 2 | 112 | 0 | 0 |
| `elnath_worldgen` | 11 | 71 | 0 | 3 |
| `elnath_sim` | 33 | 468 | 0 | 15 |
| `elnath_net` | 32 | 214 | 0 | 11 |
| `elnath_client` (`--bin elnath_client`) | 1 | 874 | 0 | 6 |
| **Total** | **79** | **1,739** | **0** | **35** |

## Callers checked

- **`elnath_core`:** `CraftSession::previews`, `quality_preview`, `purity_preview`, `RulesRegistry`, `specialization`, `agronomy`, `chronicle`, `notice`, `skill_forge` — exercised by all 112 `elnath_core` unit/`proptest!` tests and downstream `elnath_sim` / `elnath_net` / `elnath_client` callers.
- **`elnath_worldgen`:** `HydrologyBake` lazy consumer and `zero_drift` v2 region digest invariants — exercised by 71 `elnath_worldgen` tests and `elnath_sim` `plots` tests.
- **`elnath_sim`:** `Atlas::enable_living`, `Simulation::check`/`step_with_decisions`/`fast_forward`/`adopt`/`rebuild`, `progression`, `mastery`, `melee`, `plots` (`Plots::valid(actors, day)`), `civics`, `living`, `views`, and `living_seam` — exercised by 468 `elnath_sim` tests including `living_seam` (5), `progression` (5), `mastery_craft` (6), `melee` (20), `plots` (7), `civics` (10), `atlas` (25), and `sim_perf` (1).
- **`elnath_net`:** Protocol 12 (`0x454C_4E41_5448_000C`) handshake, `OwnerState`/`OwnerLedgerDelta` (`OwnerMastery`, `RegionBoard`), `Who::Wildlife`, `open_atlas` `enable_living()` opt-in, and wire/save pins — exercised by 214 `elnath_net` tests including `mastery_wire` (4), `net_perf` (4), `bridge_state`, `convergence`, `seat_recovery`, `revocation_restart`, and `wan_load_stress`.
- **`elnath_client`:** `live/panels/{focus,craft,combat,plots,civics}`, `practice`, `dialogue`, `cone`, `svf_gi::PlazaSvfGi`, `atmosphere::{spawn,attach_missing_cones,glow}`, `online`, and `live` — exercised by all 874 `elnath_client --bin elnath_client` tests, `audit_locales.py`, and `audit_shaders.py --strict`.

## Limitations

- **CPU-only / headless verification:** No Vulkan GPU run (`--smoke`, `--qa-suite`, `--qa-holdout`, `--render-qa`, `--motion-qa`), 1080p frame-time benchmark vs. legacy `FogVolume`, audio listening check, or human playtest was performed.
- **Deferred items kept explicitly gated:** `PlotAction::Harvest` validates pack room and resets the plot without emitting an item until G4 adds `ItemKind::TeaLeaf`; non-`Catalyst::None` in `CraftStep::Start` is rejected until catalyst inventory costs exist; `NoticeKind::Offering` is rejected pending item escrow; `deposit_market_coins` has no production caller yet; consensual PvP duels (`DuelOffer`/`DuelAccept`/`TogglePvp`), Skill Forge (`InscribeScroll`/`UseTechnique`), and `Who::Wildlife` server spawning/client meshes remain deferred to subsequent slices.
- **Skipped tests:** 35 pre-existing `#[ignore]` tests (opt-in release profiles, 64-seed/multi-day soaks, live PostgreSQL 18.7 tests requiring `ELNATH_DATABASE_URL`, Vulkan GPU/VRM captures, and live audio output) were not run.
