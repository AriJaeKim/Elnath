# Region melee early-press buffering and fighter flinch

- Date: 2027-01-01 JST
- Tested commit: `3e8bff7fec668f3a10c537f1535a7ef9185ff0da`
- Base: `origin/main` at `511720ab`
- Branch: `feat/sim-region-melee-buffer-flinch`
- Host: Windows 11, CPU only, debug build

## Commands

Run with `$env:CARGO_BUILD_JOBS=2` on Commit 1 (`3e8bff7fec668f3a10c537f1535a7ef9185ff0da`):

| Command | Passed | Failed | Skipped |
|---|---:|---:|---:|
| `cargo fmt --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_core -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_sim -- --test-threads=2` | 634 (35 targets) | 0 | 21 ignored |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |

Selected target counts from `cargo test -p elnath_sim -- --test-threads=2`:
- `elnath_sim` lib unit tests: 345 passed, 0 failed, 0 ignored (includes 3 new `simulation::melee` unit tests)
- `tests/melee.rs`: 32 passed, 0 failed, 0 ignored (includes 4 new integration tests)
- `tests/techniques.rs`: 17 passed, 0 failed, 0 ignored

## Callers checked

- `Simulation::check` (`crates/elnath_sim/src/simulation/check.rs`) → `Fighter::ticks_until_evade_ready` and `melee::check` / `melee::check_technique` → `Fighter::ticks_until_skill_ready`: accepts early strike, technique, guard, and dodge presses within `MELEE_INPUT_BUFFER_TICKS` (6 ticks) on `living_rev >= 1`, preserves `living_rev == 0` refusals, and refuses hard locks (`Staggered`, `GuardBroken`, `Startup`, `Active`, `hitstop_ticks > 0`, raised `Guard` for re-guard/dodge).
- `Simulation::step_with_refund_policy` (`crates/elnath_sim/src/simulation/step.rs`) → `Fighter::buffer_action`, `melee::can_fire_buffered`, `Crafter::exert`, `melee::apply`, `techniques::apply_use`: buffers early presses without cutting recovery short, overrides with the newest press, fires on the exact first legal tick, expires after `MELEE_INPUT_BUFFER_TICKS` ticks when blocked, and clears on non-melee intents or region border exit (`Crafter::exit_encounter`).
- `melee::resolve` (`crates/elnath_sim/src/simulation/melee.rs`): applies `outcome.hitstun_ticks` to `Fighter::flinch_ticks` (capped at `LONGEST_FLINCH_TICKS`, keeping `max` on overlapping hits, interrupting startup/active/recovery/rear-guard cleanly, preserving `combo_hits` across flinch, frozen during `hitstop_ticks`, resisted by `ArmoredTrade` hyper armor, superseded by `Staggered` / `GuardBroken`).
- `Simulation::save` / `Simulation::restore` (`crates/elnath_sim/src/fighter.rs`, `crates/elnath_sim/src/simulation/persist.rs`): omits `flinch_ticks` when 0 and `buffered_action` when `None` in human-readable JSON saves; validates bounds and target indices on restore.

## Performance pass

`Fighter::flinch_ticks` (`u8`) and `Fighter::buffered_action` (`Option<BufferedMeleeAction>`, `Copy`) add no heap allocations. `target_lock_aim_and_leash_break_and_zero_alloc_steady_tick` verified 0 heap allocations during steady-state melee ticks.

## Good coding practices pass

No new dependencies, no floats, no `HashMap`/`HashSet`, no changes to `CombatActionState` or `PROTOCOL_ID`. Strict `#[serde(deny_unknown_fields)]` and structural restore validation reject forged flinch and buffer states.

## Limitations

- `elnath_net` and `elnath_client` were not rebuilt or tested in this headless simulation slice (no files outside `crates/elnath_sim/` and `docs/` were modified).
- Ignored tests in `elnath_sim` (21 opt-in release profiles, 64-seed soaks, and 365-day economy sweeps) were not run.
- No GPU capture or human playtest was performed.
