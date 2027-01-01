# Combat reactions rescaled to 60 Hz

- Date: 2027-01-02 JST
- Tested commit: 1d5d0c5e857aa308e58e704deff0bbdc890da58e
- Base: `main` at 4a7ad950e15bb19050c7d85ee07dfa6f252cb838
- Host: Windows 11, CPU only, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`

## Counts

| Reaction | Before | After |
|---|---:|---:|
| Light flinch | 9 | 18 (300 ms) |
| Heavy flinch | 18 | 36 (600 ms) |
| Counter-hit bonus | 3 | 6 (100 ms) |
| Punish-counter bonus | 5 | 10 (167 ms) |
| Combo decay per earlier hit | 2 | 4 (67 ms) |
| Longest flinch (derived) | 29 | 46 (767 ms) |
| Stagger | 18 | 36 (600 ms) |
| Guard broken | 24 | 48 (800 ms) |

The longest flinch is a heavy strike's 36 plus the punish bonus of 10. It was a technique's 24 plus 5. Strikes, dodge, stamina, spirit telegraph and recovery, hitstop, guard stance, just guard, input buffer, post-stagger immunity, blockstun, whiff recovery and technique timings were not edited.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_core -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_sim --no-fail-fast -- --test-threads=2` | 644 (35 targets) | 0 | 21 ignored, opt-in |
| `cargo test --locked -p elnath_client --bin elnath_client practice:: -- --test-threads=2` | 25 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client sound:: -- --test-threads=2` | 49 | 1 | 2 ignored |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |

In the `elnath_sim` run the library had 341 passes, `melee` 41, `techniques` 18 and `hitbox` 9.

The filter `practice_tests` matches no test, because `practice_tests.rs` is mounted as `practice::tests`. It exits 0 with 0 tests run. The row above uses `practice::`.

The failed sound test is `a_hit_from_behind_a_raised_guard_sounds_no_block`. It expects a guard to survive a hit from behind, which has not been true since flinch was added. The [evidence for its fix](https://github.com/AriJaeKim/Elnath/pull/264) records 6 failures in 6 runs on an earlier `main`. That fix reached `main` after this base. The failure was not rerun on this base without the change.

## What the new tests show

- `a_light_hit_is_minus_11_ticks_and_a_heavy_hit_plus_7`: ticks until each side can start its next strike, after a hit on the first active tick. The attacker swings for real. The target is a saved fighter given that hit's hitstop and flinch, since fighters cannot hit each other yet.
- `reactions_saved_under_the_old_counts_run_out_as_saved`: saves with a flinch of 9, 18 or 29, a stagger of 18 or a guard break of 24 load, round-trip on every tick and end on time.
- `a_strike_saved_mid_swing_under_the_old_hitstun_loads_with_todays` and `a_world_saved_mid_swing_under_the_old_hitstun_leaves_no_stale_digest`: a strike saves its own hitstun, and validation compares it with today's. Without the upgrade, such a save would be refused. Any other wrong hitstun still is.
- `repeated_spirit_strikes_never_stunlock_an_idle_fighter`: 3,600 ticks standing still, with at least 60 free ticks between blows.
- `the_builtin_rules_digest_did_not_move_with_the_reaction_counts`: pinned to `7e2e222bddd6641860fcb1d0a06aa71416dde8853ddffdf1837fc8f50d633534`. `elnath_core` has no changes.

The old-count saves are today's saves with the old numbers edited in and sealed again. No save file written by an older build was used.

## Callers checked

- `melee::resolve` applies flinch, stagger and guard break to fighters and the spirit. Covered by `tests/melee.rs`, `tests/techniques.rs` and the `simulation::melee` unit tests.
- `Simulation::restore` (`persist.rs::adopt`) and `Atlas::restore` both call `Crafter::upgrade_legacy_combat`, which adds `Fighter::upgrade_legacy_strike` to the existing dodge upgrade. Each has a mid-swing test.
- `PracticeDummy::take` and `practice::fight` use the same flinch constants. A guarded heavy strike moves the dummy for 18 ticks, up from 9, because a guard halves the flinch. `LEAN_RAD_PER_TICK` went from 0.016 to 0.008 so the dummy leans as far as before.

## Performance pass

The combat tick has changed constants and no new work. The strike upgrade runs once per actor on load. The zero-allocation melee test passes. No timing was measured.

## Good coding practices pass

No new dependency, float in the simulation, save field, protocol change or living revision. Old hitstun values are named constants, and the upgrade runs after the digest check.

## Limitations

- Recordings at living revision 1 that hold a connecting strike, a stagger or a guard break may be refused or end on a different digest.
- No person played it and there was no GPU run. How the longer reactions feel is open in the backlog.
- Whether chained heavy strikes can keep the Training Spirit from ever attacking was not measured.
- `elnath_net` tests, the other client tests and the 21 opt-in tests were not run.
