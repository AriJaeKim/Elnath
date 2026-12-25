# Wave P1-D: 4-Phase Simultaneous Combat Resolver

- Date: 2026-12-25 JST
- Tested commit: `8d3487962e4af243d01a15b180f1fc5818af613c`
- Base: `origin/main` at `75d0fa8f5953753ba24463283e339ebb64d09105`
- Host: Windows 11, CPU-only, debug build (`CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

## Commands

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_sim -- --test-threads=4` | 330 (27 targets; lib 159 incl. 19 `combat::tests`, integration 171) | 0 | 15 ignored (pre-existing opt-in profiles, seed/economy sweeps, long soaks) |
| `python -I -B tools/lint_hotpaths.py` | pass (exit 0; 133 runtime files, 179 findings, 0 new) | 0 | 11 test-only files skipped by linter |
| `python -I -B tools/lint_hotpaths.py crates/elnath_sim/src/combat.rs --strict` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |

## Behavior and coverage

- **Pure-integer 4-phase resolver (`crates/elnath_sim/src/combat.rs`, exported via `pub mod combat;` in `crates/elnath_sim/src/lib.rs`):**
  - Zero floats (`f32`/`f64`), zero `HashMap`/`HashSet`, panic-free over extreme `i64`/`u32` inputs, canonical `ActorId` ordering with explicit `CombatError::DuplicateActorId` validation.
  - **Phase 1 (Movement, Spacing / *Maai*, & Per-Activation Contact Deduplication):** Simultaneous `move_delta_mm` advancement, bounded `ActiveAttackContacts` (`MAX_ACTIVE_CONTACTS = 16`) carried across ticks with a hard 16-target cleave cap per activation sorted deterministically by `(dist_mm ASC, target_id ASC)` before re-sorting canonically for Phase 2 — guaranteeing each `(attacker, attack_id)` activation contacts any target at most once even with 17+ surviving zero-pushback targets inside the hitbox (`MECHANICS_LOCK.md` §4) without emitting spurious whiff events on ticks 2–3 after solid contact, sanctuary and mutual `duel_id` consent gate (`CombatRuleset::{Pve, PvpDuel}`), exact overflow-checked `u128` `horizontal_distance_mm` over `i64::MIN..=i64::MAX`, *maai* classification (`Jam` `< 35%`, `SweetSpot` `60%..=95%`, `Standard`), and whiff penalty (`whiff_extra_recovery_ticks`).
  - **Phase 2 (Clash/Trade Arbitration):** Order-independent symmetric pair resolution (`Clash` with exact opposite vectors `(-axis, +axis)` derived from one shared separation axis — handling distinct positions, distinct coincident facings, and indistinguishable coincident identical facings — plus `ArmoredTrade`, `CounterHit`, and `PunishCounter`).
  - **Phase 3 & 4 (Symmetric Shared-Snapshot Defense, Guard Economy, Damage Proration, Poise/*Kuzushi*, & Post-Stagger Immunity):** All simultaneous incoming hits on a defender resolve against that defender's shared start-of-tick snapshot (`initial_stamina`, `initial_exhausted`, `initial_combo_hits_received`, `initial_poise_damage_taken`, `initial_immunity_ticks`, `is_staggered`), eliminating `ActorId` ordering bias in combo proration, guard stamina depletion, guard break, and poise break. Poise breaks are rejected while `CombatActionState::Staggered`, and the `>= 6`-tick `post_stagger_immunity_ticks` countdown begins only after stagger recovery ends (never decrementing while `Staggered`).
- **Performance pass:**
  - `CombatScratch::with_capacity(n)` pre-allocates the exact worst-case `n * (n - 1)` directed pairs and `n * (n - 1) + 2 * n` events.
  - `scratch_hot_path_performs_zero_heap_allocations_and_rejects_duplicates` ran 1,000 consecutive 3-combatant ticks via `CombatScratch::resolve` under `crate::heap::allocated`, recording `0` calls / `0` bytes.
  - `scratch_sparse_to_dense_ten_overlapping_attackers_zero_alloc` transitioned `CombatScratch::with_capacity(10)` from a sparse 2-actor tick directly into 10 mutually overlapping attackers (90 directed pairs, 100 trade+stagger events, 45 clash events) under `crate::heap::allocated`, recording `0` calls / `0` bytes.
- **Test coverage (19 tests in `combat::tests`, including 7 blind-review regression tests):**
  - `post_stagger_immunity_holds_across_18_stagger_and_6_recovery_ticks` (24-tick stagger + post-stagger recovery immunity regression)
  - `simultaneous_attackers_id_swap_invariance_for_proration_and_guard` (attacker `ActorId` swap invariance for both combo proration and guard depletion)
  - `active_strike_deduplicates_contact_across_three_active_ticks` (3-tick active-frame deduplication, multi-target entry, fresh `attack_id` reset, and `PerfectEvade` deduplication)
  - `active_strike_with_17_zero_pushback_targets_never_double_hits_across_ticks` (17 surviving zero-pushback targets across 3 active ticks verifying hard 16-target cleave cap, `0` hits on ticks 2–3, zero heap allocations via `CombatScratch::with_capacity(18)`, and permutation invariance)
  - `scratch_sparse_to_dense_ten_overlapping_attackers_zero_alloc` (10-attacker 90-pair zero-allocation regression)
  - `coincident_position_identical_facing_clash_separates_oppositely` (coincident position + identical/collinear facing opposite-vector clash separation)
  - `horizontal_distance_mm_exact_at_extreme_coordinates` (exact floor distance at `(1i64 << 62) + 1`, full-axis `i64::MIN..=i64::MAX`, exact non-saturating `[i64::MAX, i64::MAX]`, and exact saturation at `[i64::MIN, i64::MIN]` to `[i64::MAX, i64::MAX]`)
  - Plus the 9 original unit tests and 3 `proptest!` suites (permutation invariance, extreme-input zero-panic bounds, multi-tick conservation and stagger immunity).

## Callers checked

None yet — `crates/elnath_sim/src/combat.rs` is a disjoint leaf module (`pub mod combat;`) for Integrator 1 to wire into `simulation/*`, `action_fsm.rs`, `hitbox.rs`, and workspace indexes in the rollup integration step. All 311 pre-existing `elnath_sim` tests were re-run and passed.

## Limitations

- Leaf module only; not yet wired into `Simulation::step`, `elnath_net`, or `elnath_client` (disjoint file ownership by design for Wave P1-D).
- `docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, and `docs/BACKLOG.md` were intentionally left untouched for Integrator 1.
- CPU-only debug verification on Windows 11; 15 pre-existing ignored tests, release timing benchmarks, other workspace crates (`elnath_core`, `elnath_worldgen`, `elnath_net`, `elnath_client`), GPU runs, and human playtests were not run.
