# Wave P1-C (`craft_session`) verification · 2026-12-25 JST

Tested code at `5cfaadf342fb2fadb8420c21fc0c8af01af71186` against frozen Gate 0B base `b8df098b99d65c89c169aa96689ddb1ae1d7e2e1` on `primary Windows 11 desktop` (CPU-only; debug assertions enabled). This evidence is a separate documentation commit.

## Results

| Command | Exit | Result |
|---|---:|---|
| `cargo fmt --all -- --check` | 0 | No output, 2.33 s |
| `cargo clippy --locked -p elnath_core --all-targets -- -D warnings` | 0 | 0 warnings, 0.74 s |
| `cargo test --locked -p elnath_core -- --test-threads=4` | 0 | 59 passed, 0 failed, 0 ignored (unit: 59 passed; doc-tests: 0 passed; includes 18 `craft_session::tests`: 14 unit + 4 `proptest!`), 2.00 s |
| `python -I -B tools/lint_hotpaths.py` | 0 | 133 runtime files scanned (11 test-only skipped), 179 findings (0 new findings; 0 in `craft_session.rs`), 5.54 s |
| `python -I -B tools/audit_privacy.py` | 0 | 0 findings across tracked files, 2.99 s |

Cargo ran with `RUSTC_WRAPPER=""`, `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, and `CARGO_PROFILE_TEST_DEBUG=0`.

## Behavior and coverage

- **Pure-integer 60 Hz physical state (`crates/elnath_core/src/craft_session.rs`):** Zero floats, zero panics, zero heap allocations (`CraftSession`, `CraftSessionReplay`, `SessionEvents`, `CraftOutcome`, `InputPurities`, and all four discipline states are `Copy`). Temperatures use decidegrees Celsius (`temp_dc: i32`, $0.1\,^\circ\text{C}$) with stall-free Newton cooling; progress/phase fractions use basis points (`_bp: u16`, `0..=10_000`); purity is bounded to `0..=100` (`MAX_PURITY`) and quality to `30..=100`.
- **Apprentice Quick-Craft & Mastery Process (`CraftSession`):** `quick_craft` always yields a usable `QualityTier::Standard` `Item` with `streak = 0` and a valid `CraftStamp`. `CraftSession` drives interactive 60 Hz mastery sessions over all six frozen `CraftStep` variants (`Start`, `Work`, `Refine`, `Temper`, `Finish`, `Cancel`) and optional `StepOption` choices. Both paths require `Maker::Actor(_)` and reject `Maker::Resident(_)` upfront with `CraftSessionError::UnsupportedMaker`.
- **Four discipline solvers (zero-bricking):**
  - **Smithing (`RECIPE_BLADE`):** Forge austenitizing, Scheil TTT cooling across `QuenchMedium::{Water, EmulsionOil, Air}` trading `martensite_bp` vs. `bainite_bp` vs. `pearlite_bp` + quench stress, and $200\text{–}320\,^\circ\text{C}$ oxide temper-color bands (`PaleStraw`, `Purple`, `SpringBlue`, `OverTemperedGrey`) with mid-session re-heat recovery via `Refine`.
  - **Pottery (`RECIPE_POT`):** Wheel centering + Orton pyrometric cone heat-work integration (`heat_work: u32` -> `Unfired`, `BisqueCone06`, `MidFireCone6`, `StonewareCone10`, `OverFiredBlister`) + redox damper (`KilnAtmosphere`) driving `Fe2O3 -> FeO` `Celadon` and `Oxblood` glaze finishes.
  - **Alchemy (`RECIPE_HERBAL_TONIC`):** Solvent temperature windows (`Water`, `HydroAlcohol`, `ColdGlycerin`) balancing potency extraction against volatile boil-off and scorching impurity load, plus cold clarification/sealing (`AirtightSeal`).
  - **Cooking/Tea (`RECIPE_WAYFARER_RATION`):** $100.0\,^\circ\text{C}$ (`1_000 dc`) water-activity evaporative plateau gating Maillard vs. caramelization vs. char, `Refine` Deglaze anti-char brake, and tea L-theanine vs. EGCG steep kinetics where over-steeped infusions remain usable as `TeaProfile::AstringentMordant` (`usable_as_dye_mordant = true`).
- **Unforgeable replay-only wire representation & validation:**
  - `CraftSession` records a fixed-capacity stack action log (`MAX_SESSION_EVENTS = 64` non-terminal steps in `SessionEvents`, `trailing_ticks: u16`, and optional `TerminalAction`) with `CraftSessionError::ActionLogFull` on overflow while still permitting `Finish` and `Cancel` (zero-bricking).
  - `CraftSession` serializes strictly as `CraftSessionReplay { config, events, trailing_ticks, terminal }` (omitting default/empty fields only in human-readable JSON and encoding all fields in fixed order for binary codecs). No mutable physics counters (`impurity_bp`, `refinement_actions`, `temp_dc`, `work_progress_bp`, `process`, etc.) are serialized or trusted on decode; `#[serde(deny_unknown_fields)]` rejects any forged wire fields, and `CraftSession::from_replay` / `from_json` / `Deserialize` reconstruct every counter deterministically from `config` + genuine `CraftStep`s.
  - `CraftSession::valid` replays `self.to_replay()` against `RulesRegistry` and asserts exact state equality, rejecting any in-memory field tampering in `apply_step()`, `finish()`, `purity_preview()`, and `quality_preview()`.
  - `CraftOutcome::valid_with_rules` enforces `reachable_quality_bounds(mode, discipline, execution_score_bp, purity, catalyst_used)` alongside player-actor provenance, recipe/discipline `MakerTrait` matching, mode tier/streak/execution rules, quantized `skill_level`, and `usable_as_dye_mordant` exclusivity to `Mastery` `CookingTea` without `ClearInfusion`.
- **Property-based & extrema coverage (`proptest` + regression tests):** 4 `proptest!` suites plus 5 targeted regression tests cover `i32::MIN`/`i32::MAX`, `u16::MAX` ticks, `u64::MAX - 5`/`u64::MAX` `started_tick`, `Maker::Resident` rejection, `MAX_SESSION_EVENTS` cap + zero-bricking `Finish`, unknown/forged JSON fields (`"refinement_actions": 4`, `"impurity_bp": 7200`, `"temp_dc"`, `"process"`), malformed replays (terminal step in `events`, `trailing_ticks` after `terminal`, total ticks `> MAX_SESSION_TICKS`), contradictory/impossible `CraftOutcome` metadata, canonical JSON + positional binary round-trips of Active/Finished/Cancelled sessions, and anti-laundering bounds.
- **Performance & Good Coding Practices passes:** O(1) zero-allocation 60 Hz `tick_one`, bounded stack-only `InputPurities` (`<= 8`) and `SessionEvents` (`<= 64`) deserialization, bounded `CraftSession::from_json` (`<= 16 KiB`), strict `#[serde(deny_unknown_fields)]`, 0 clippy warnings, and 0 new `lint_hotpaths.py` findings.

## Scope & skipped checks

- Leaf-module scope per Parallel Wave P1-C: only `crates/elnath_core/src/craft_session.rs`, the 1-line `pub mod craft_session;` export in `crates/elnath_core/src/lib.rs`, and this evidence file were touched.
- `elnath_sim`, `elnath_worldgen`, `elnath_net`, `elnath_client`, shared doc indexes (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`), GPU runs, and human playtests were not run (Integrator 1 wires shared hubs and updates indexes).

## Raw log SHA-256

| Output | SHA-256 |
|---|---|
| Format check | `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855` |
| Clippy (`elnath_core`) | `b9a2b277c2c0e4f36ea9cc940615fbbb82b081ff7032ac48107ef48444836dce` |
| Unit + `proptest` (`elnath_core`) | `97ec209419839fc024975491638e7cc67f9fc2d9b6a4c20a88cd2dc64d93a5e6` |
| Hot-path lint | `56d8e82fa878d575a0f982b76016894fd9df146b21281efac313fdf6c03b06fd` |
| Privacy audit | `965f3d847c80319b2ee81be9ade352a158bdc3bde7eb06e141c666ab33359181` |
