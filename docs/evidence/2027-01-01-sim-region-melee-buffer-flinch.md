# Region melee early-press buffering and fighter flinch

- Date: 2027-01-01 JST
- Tested commit: `92b6db97665d5523899b77f496f58e45a3740b44`
- Base: `origin/main` at `511720ab`
- Branch: `feat/sim-region-melee-buffer-flinch`
- Host: Windows 11, CPU only, debug build

## Commands

Run with `$env:CARGO_BUILD_JOBS=2` on fix commit (`92b6db97665d5523899b77f496f58e45a3740b44`):

| Command | Passed | Failed | Skipped |
|---|---:|---:|---:|
| `cargo fmt --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_core -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_sim -- --test-threads=2` | 638 (35 targets) | 0 | 21 ignored |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |

Selected target counts from `cargo test -p elnath_sim -- --test-threads=2`:
- `elnath_sim` lib unit tests: 345 passed, 0 failed, 0 ignored (includes 3 new `simulation::melee` unit tests)
- `tests/melee.rs`: 35 passed, 0 failed, 0 ignored (includes 7 new integration tests)
- `tests/techniques.rs`: 18 passed, 0 failed, 0 ignored (includes 1 new buffered technique test)

## Review findings fixed

- **P1 (`persist.rs` + `step.rs`):** Rejected forged `buffered_action.is_some()` and `flinch_ticks > 0` on `living.rev == 0` during restore (`valid_crafter`), and gated buffered execution in `step_with_refund_policy` on `can_buffer` (`living.rev >= 1`). Covered by `rev_0_restore_rejects_forged_flinch_and_buffered_action`.
- **P2 (`fighter.rs`):** Rejected `buffered_action.is_some()` alongside `Staggered`, `GuardBroken`, `Startup`, and `Active` in `Fighter::valid`. Covered by `restore_rejects_buffered_action_in_unbufferable_states`.
- **P3 (`docs/FEATURE_CATALOG.md`, `session.rs`, `tests/melee.rs`, `tests/techniques.rs`):** Updated the Wave P1-D + Wire 2A catalog row to match the new behavior, documented `living_rev = 1` replay compatibility in `session.rs`, fixed the comment in `tests/melee.rs`, and added `crossing_a_border_clears_a_pending_buffered_action` and `buffered_technique_fires_on_first_legal_tick`.

## Callers checked

- `Simulation::check` (`crates/elnath_sim/src/simulation/check.rs`) → `Fighter::ticks_until_evade_ready` and `melee::check` / `melee::check_technique` → `Fighter::ticks_until_skill_ready`: accepts early strike, technique, guard, and dodge presses within `MELEE_INPUT_BUFFER_TICKS` (6 ticks) on `living_rev >= 1`, preserves `living_rev == 0` refusals, and refuses hard locks (`Staggered`, `GuardBroken`, `Startup`, `Active`, `hitstop_ticks > 0`, raised `Guard` for re-guard/dodge).
- `Simulation::step_with_refund_policy` (`crates/elnath_sim/src/simulation/step.rs`) → `Fighter::buffer_action`, `melee::can_fire_buffered`, `Crafter::exert`, `melee::apply`, `techniques::apply_use`: buffers early presses on `living_rev >= 1` without cutting recovery short, overrides with the newest press, fires on the exact first legal tick, expires after `MELEE_INPUT_BUFFER_TICKS` ticks when blocked, and clears on non-melee intents or region border exit (`Crafter::exit_encounter`).
- `melee::resolve` (`crates/elnath_sim/src/simulation/melee.rs`): applies `outcome.hitstun_ticks` to `Fighter::flinch_ticks` (capped at `LONGEST_FLINCH_TICKS`, keeping `max` on overlapping hits, interrupting startup/active/recovery/rear-guard cleanly, preserving `combo_hits` across flinch, frozen during `hitstop_ticks`, resisted by `ArmoredTrade` hyper armor, superseded by `Staggered` / `GuardBroken`).
- `Simulation::save` / `Simulation::restore` (`crates/elnath_sim/src/fighter.rs`, `crates/elnath_sim/src/simulation/persist.rs`): omits `flinch_ticks` when 0 and `buffered_action` when `None` in human-readable JSON saves; rejects rev-0 flinch/buffer, unbufferable action + buffer combinations, out-of-range timers, and out-of-bounds targets on restore.

## Performance pass

`Fighter::flinch_ticks` (`u8`) and `Fighter::buffered_action` (`Option<BufferedMeleeAction>`, `Copy`) add no heap allocations. `target_lock_aim_and_leash_break_and_zero_alloc_steady_tick` verified 0 heap allocations during steady-state melee ticks.

## Good coding practices pass

No new dependencies, no floats, no `HashMap`/`HashSet`, no changes to `CombatActionState` or `PROTOCOL_ID`. Strict `#[serde(deny_unknown_fields)]` and structural restore validation reject forged flinch and buffer states.

## Limitations

- Older `living_rev = 1` session recordings where a fighter took an unblocked hit may now encounter `Flinching` refusals or changed replay digests (JSON saves remain backward-compatible via serde defaults).
- `elnath_net` and `elnath_client` were not rebuilt or tested in this headless simulation slice (no files outside `crates/elnath_sim/` and `docs/` were modified).
- Ignored tests in `elnath_sim` (21 opt-in release profiles, 64-seed soaks, and 365-day economy sweeps) were not run.
- No GPU capture or human playtest was performed.
