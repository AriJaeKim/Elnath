# Perfect Evade stamina and dodge protection

- Date: 2026-12-31 JST
- Tested commit: 7e4034fe8f3e92fc5acc8a358ff4709273f23cb5
- Base: origin/main at 533c9c9c056c467ca920264bfee598d4ecd5e1a9
- Host: Windows x86_64, Intel Core i7-11370H, unoptimized with debug information disabled

## Commands

Cargo used `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_BUILD_JOBS=2` and `CARGO_INCREMENTAL=0`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | none |
| `cargo clippy -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | 0 | none |
| `cargo test -p elnath_sim` | 611 | 0 | 21 marked ignored |
| `python -I -B tools/generate_architecture_map.py` | pass (exit 0) | 0 | none |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | none |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 | none |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | none |
| `python -I -B tools/audit_save_compat.py --check-repo` | pass (exit 0) | 0 | none |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | none |

## Callers checked

- `Simulation::step` applied the 180 cost to 600 stamina. The Training Spirit hit at offset 4 restored 120 to reach 540. A checkpoint before contact replayed to the same digest. A second checkpoint after contact matched uninterrupted play through recovery. The regeneration delay continued counting down.
- `melee::resolve` now supplies the actual motion offset to `CombatScratch`. The resolver already skipped each evaded group before HP and poise resolution. Confirmed contact at every offset 3 through 16. Hits staggered at 3 and 16. Offsets 4 through 15 protected HP and poise, including a separate hit during an existing stagger. Only 4 through 9 earned the refund.
- `Crafter::apply_combat_stamina` previously discarded the refund above 420. The resolver snapshot, writeback and `Dodge::valid` share a ceiling of 420 before protection starts and 540 thereafter. Tests reject excess stamina and mismatched delays. Legacy conversion is unchanged.

## Performance and coding practices

- Before and after, the warmed two-actor melee fixture measured zero heap allocation calls over ten ticks. Baseline command `cargo test -p elnath_sim --test melee target_lock_aim_and_leash_break_and_zero_alloc_steady_tick` passed on the base. The full suite exercised the same assertion on the tested commit.
- Reused integer combat resolution and the existing dodge clock. No new dependency, simulation authority, serialized field or schema change. Formatting, lint and audits passed.

## Limitations

The first focused run rejected the fixture's manually displaced spirit on restore. Spawning it on terrain fixed the fixture and all five focused melee tests passed. The terminal and journal resumed each other's commits in the full suite. No terminal-to-desktop application exchange, GPU run or human playtest was performed. Recordings that depended on the old lost refund can diverge after contact. The save bounds verify timing and amount, not historical proof of a hit. Independent review remains pending.

## Rebase provenance

- Rebased onto origin/main 09389839bfe431c5a18938ea4a29535b3cda21f4 (Commit 1 rebased SHA: fafe5e73).
- Resolved generated docs/ARCHITECTURE_MAP.md (via python -I -B tools/generate_architecture_map.py) and moved the melee/dodge summary in docs/SYSTEMS.md from Specialization & focus loadouts to Stamina and dodge.
- Verified git diff 7e4034fe fafe5e73 -- crates/elnath_sim/ is empty (all simulation files are bit-identical to tested commit 7e4034fe; 533c9c9c..09389839 touched only crates/elnath_client/ and docs). Full headless clippy and tests run on exact HEAD in GitHub CI.
