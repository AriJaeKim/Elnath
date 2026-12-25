# Live-Wiring Slice 2A: PvE Melee Combat

- Date: 2026-12-26 JST
- Tested commit: `cb619c6c4ad3d3ed10685a966022fadb454a036b` (blind-review fixes on top of `72a8c450241385df413329686bd59a0f307a1909`)
- Base: `origin/main` at `776ebc2cfa56fbdc36b3ea037d600c6701f27c30` (with `--no-ff` merge of `origin/feat/wire-s0-sim-seam` at `d4270ba0`)
- Host: Windows x86_64, CPU debug/test profile (headless, no GPU)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -j 2 -p elnath_sim -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_sim --test melee --test hitbox --test sim_perf --test living_seam` | 35 (`melee` 20, `hitbox` 9, `living_seam` 5, `sim_perf` 1) | 0 | 7 (`sim_perf` opt-in `--release` multi-day / profile benchmarks) |
| `cargo test --locked -j 2 -p elnath_sim --lib -- simulation::tests:: craft::tests::` | 42 | 0 | 0 (199 filtered out) |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- practice:: panels::combat --test-threads=2` | 18 (`practice::` 17, `panels::combat` 1) | 0 | 0 (845 filtered out) |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- dialogue::tests::bundles_match --test-threads=2` | 1 | 0 | 0 (862 filtered out) |
| `cargo test --locked -j 2 -p elnath_sim --test atlas` | 25 | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0; 0 errors) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `git diff --check` and `git diff --check HEAD~1..HEAD` | pass (exit 0) | 0 | 0 |

## Callers checked

- `crates/elnath_sim/src/fighter.rs`, `crates/elnath_sim/src/craft.rs`, `crates/elnath_sim/src/simulation/melee.rs`, `crates/elnath_sim/src/simulation/step.rs`: exercised by all 20 tests in `crates/elnath_sim/tests/melee.rs` (`a_strike_first_connects_on_tick_t_plus_6`, `simultaneous_strikes_trade_regardless_of_slot_order`, `sanctuary_rejects_strikes_already_in_flight`, `one_swing_hits_a_target_once`, `defeat_resets_without_item_loss`, `combat_state_survives_save_mid_swing`, `bladesmith_becomes_reachable`, `fighter_dodge_validation_and_unimplemented_primitive_refusals`, `target_lock_aim_and_leash_break_and_zero_alloc_steady_tick`, and the 11 review tests below), plus `hitbox` (9/9), `living_seam` (5/5), `sim_perf` (1/1), and `simulation::tests::` + `craft::tests::` (42/42).
- `crates/elnath_client/src/practice.rs`: exercised by 17 `practice::` tests verifying `J` / `N` / `H` queue `RegionIntent::UseSkill` via `QueuedIntent` outside sanctuary while preserving the local client-only practice dummy and unchanged replay inside sanctuary.
- `crates/elnath_client/src/live/panels/combat.rs` and `assets/locales/panels/combat.{en-US,ja-JP}.ftl`: exercised by `live::panels::combat::tests::combat_panel_hides_in_sanctuary_and_updates_with_zero_steady_allocs`, `dialogue::tests::bundles_match_and_every_message_renders`, and `tools/audit_locales.py`.

## Blind-review fixes

| Finding | Behavior now | Test in `crates/elnath_sim/tests/melee.rs` |
|---|---|---|
| P2-1 | `Dodge`, non-zero `Move`, `Gather`, Forage, strikes and guard are refused while staggered or guard-broken. A zero `Move` stays legal so a refused frame can idle. | `stagger_and_guard_break_refuse_every_escape`, `the_spirit_staggers_an_idle_fighter_who_cannot_dodge_out` |
| P2-2 | A dodge starts only from ready or in the last 6 recovery ticks. | `a_dodge_starts_only_from_ready_or_late_recovery` |
| P2-3 | A guard with `Target::Actor` and zero aim faces that actor. | `a_target_locked_guard_faces_the_locked_actor` |
| P2-4 | `Fighter::combat_recovery_ticks` stays in the save until the stamina delay is at most 9. | `every_tick_after_a_bystander_just_guard_saves_and_restores` |
| P2-5 | Restore and admit check the spirit's `marker`, `entrance` and `body` against the terrain. Leaving a region ends the encounter. | `restore_refuses_a_spirit_off_valid_ground`, `crossing_a_border_leaves_the_spirit_behind` |
| P2-6 | Victory, defeat and leash break share `Fighter::reset_encounter`. | `a_leash_break_resets_both_combatants` |
| P3 | Combo and immunity are bounded, a raised guard cannot be recast, attack ids restart at idle, and the unused panel line is gone. | `a_saved_spirit_has_bounded_combo_and_immunity`, `a_raised_guard_refuses_a_dodge_and_a_second_guard`, `heavy_strikes_stagger_and_defeat_the_spirit` |

## Performance & Good Coding Practices Pass

- **Performance:** `simulation/melee.rs` keeps a `thread_local! { RefCell<MeleeScratch> }` wrapping `CombatScratch` + reusable `Vec<CombatantSnapshot>` and exits immediately when all fighters are idle, verified at `0` heap allocations across steady-state combat ticks in `target_lock_aim_and_leash_break_and_zero_alloc_steady_tick` and leaving all 6 `sim_perf` digest pins untouched. `live/panels/combat.rs` caches split Fluent templates and pre-reserves `Text` buffers, verified at `0` heap allocations on both steady-state and updating HUD frames.
- **Good coding practices:** Rev-0 simulations continue refusing `UseSkill` with `NOT_YET_IMPLEMENTED` so legacy saves and `e24e76e-session.json` remain byte-identical. `CombatActionState::Dodge { offset }` validation in `fighter.rs` is tightened to `offset < DODGE_TICKS` (`0..=9`). All pushback and spirit approach steps route exclusively through `Terrain::walk`, sanctuary membership is rechecked on post-move bodies at impact, `FighterView` preserves its exact Wave 1 `N0` wire layout, and `TrainingSpirit` lives on `Fighter` as `Option<TrainingSpirit>` (zero JSON bytes while idle/asleep) with strict `valid()` checks and no silent repair.

## Limitations

- **Slot order in a locked guard:** intents apply in slot order, so a guard locked onto a lower slot sees that actor after this tick's move, and one locked onto a higher slot sees them before it.
- **Bystander HP:** an actor hurt by another actor's spirit keeps the lost HP until an encounter of their own ends.
- **Refusal text:** the new refusal reasons have no locale keys, so the client shows them in English, as it already does for `Skill on cooldown`.
- **PvE only:** `melee::resolve` runs `CombatRuleset::Pve`; consensual PvP duels (`DuelOffer`, `DuelAccept`, `TogglePvp`, `CombatRuleset::PvpDuel`) remain deferred to Slice 3C.
- **CPU-only verification:** All checks ran headless on CPU; no GPU visual check or human playtest of the combat panel or clearing combat feel was performed.
- **Rollup note:** `Atlas::enable_living` currently updates `Atlas.living_rev` without propagating `living_rev` into already-loaded region `Simulation` instances (`atlas.rs` was left untouched per slice file ownership; the integrator should wire propagation during rollup).
- Workspace documentation indexes (`docs/FEATURE_CATALOG.md`, `docs/ARCHITECTURE_MAP.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were left untouched for the rollup integrator.
