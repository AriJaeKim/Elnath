# Live-Wiring Slice 2A: PvE Melee Combat

- Date: 2026-12-26 JST
- Tested commit: `72a8c450241385df413329686bd59a0f307a1909`
- Base: `origin/main` at `776ebc2cfa56fbdc36b3ea037d600c6701f27c30` (with `--no-ff` merge of `origin/feat/wire-s0-sim-seam` at `d4270ba0`)
- Host: Windows x86_64, CPU debug/test profile (headless, no GPU)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_sim -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_sim --test melee --test hitbox --test sim_perf --test living_seam` | 24 (`melee` 9, `hitbox` 9, `living_seam` 5, `sim_perf` 1) | 0 | 7 (`sim_perf` opt-in `--release` multi-day / profile benchmarks) |
| `cargo test --locked -j 2 -p elnath_sim --lib -- simulation::tests:: craft::tests::` | 42 | 0 | 0 (199 filtered out) |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- practice:: panels::combat --test-threads=2` | 18 (`practice::` 17, `panels::combat` 1) | 0 | 0 (845 filtered out) |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- dialogue::tests::bundles_match --test-threads=2` | 1 | 0 | 0 (862 filtered out) |
| `python -I -B tools/audit_locales.py` | pass (exit 0; 248 base keys, 8 panels / 24 panel keys, `combat` 10 keys in `en-US` and `ja-JP`, 0 errors) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `git diff --check HEAD~2..HEAD` | pass (exit 0) | 0 | 0 |

## Callers checked

- `crates/elnath_sim/src/fighter.rs`, `crates/elnath_sim/src/craft.rs`, `crates/elnath_sim/src/simulation/melee.rs`, `crates/elnath_sim/src/simulation/step.rs`: exercised by all 9 tests in `crates/elnath_sim/tests/melee.rs` (`a_strike_first_connects_on_tick_t_plus_6`, `simultaneous_strikes_trade_regardless_of_slot_order`, `sanctuary_rejects_strikes_already_in_flight`, `one_swing_hits_a_target_once`, `defeat_resets_without_item_loss`, `combat_state_survives_save_mid_swing`, `bladesmith_becomes_reachable`, `fighter_dodge_validation_and_unimplemented_primitive_refusals`, `target_lock_aim_and_leash_break_and_zero_alloc_steady_tick`), plus `hitbox` (9/9), `living_seam` (5/5), `sim_perf` (1/1), and `simulation::tests::` + `craft::tests::` (42/42).
- `crates/elnath_client/src/practice.rs`: exercised by 17 `practice::` tests verifying `J` / `N` / `H` queue `RegionIntent::UseSkill` via `QueuedIntent` outside sanctuary while preserving the local client-only practice dummy and unchanged replay inside sanctuary.
- `crates/elnath_client/src/live/panels/combat.rs` and `assets/locales/panels/combat.{en-US,ja-JP}.ftl`: exercised by `live::panels::combat::tests::combat_panel_hides_in_sanctuary_and_updates_with_zero_steady_allocs`, `dialogue::tests::bundles_match_and_every_message_renders`, and `tools/audit_locales.py`.

## Performance & Good Coding Practices Pass

- **Performance:** `simulation/melee.rs` keeps a `thread_local! { RefCell<MeleeScratch> }` wrapping `CombatScratch` + reusable `Vec<CombatantSnapshot>` and exits immediately when all fighters are idle, verified at `0` heap allocations across steady-state combat ticks in `target_lock_aim_and_leash_break_and_zero_alloc_steady_tick` and leaving all 6 `sim_perf` digest pins untouched. `live/panels/combat.rs` caches split Fluent templates and pre-reserves `Text` buffers, verified at `0` heap allocations on both steady-state and updating HUD frames.
- **Good coding practices:** Rev-0 simulations continue refusing `UseSkill` with `NOT_YET_IMPLEMENTED` so legacy saves and `e24e76e-session.json` remain byte-identical. `CombatActionState::Dodge { offset }` validation in `fighter.rs` is tightened to `offset < DODGE_TICKS` (`0..=9`). All pushback and spirit approach steps route exclusively through `Terrain::walk`, sanctuary membership is rechecked on post-move bodies at impact, `FighterView` preserves its exact Wave 1 `N0` wire layout, and `TrainingSpirit` lives on `Fighter` as `Option<TrainingSpirit>` (zero JSON bytes while idle/asleep) with strict `valid()` checks and no silent repair.

## Limitations

- **PvE only:** `melee::resolve` runs `CombatRuleset::Pve`; consensual PvP duels (`DuelOffer`, `DuelAccept`, `TogglePvp`, `CombatRuleset::PvpDuel`) remain deferred to Slice 3C.
- **CPU-only verification:** All checks ran headless on CPU; no GPU visual check or human playtest of the combat panel or clearing combat feel was performed.
- **Rollup note:** `Atlas::enable_living` currently updates `Atlas.living_rev` without propagating `living_rev` into already-loaded region `Simulation` instances (`atlas.rs` was left untouched per slice file ownership; the integrator should wire propagation during rollup).
- Workspace documentation indexes (`docs/FEATURE_CATALOG.md`, `docs/ARCHITECTURE_MAP.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were left untouched for the rollup integrator.
