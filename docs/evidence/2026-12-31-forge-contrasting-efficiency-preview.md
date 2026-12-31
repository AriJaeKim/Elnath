# Contrasting-case technique efficiency comparison in Skill Forge

- Date: 2026-12-31 JST
- Tested commit: 4df30ad6d1772b70cdbbd14276517e46d404a78b
- Base: main at 47cde84f058221a0f9769ccbccb1a87e27dc180d
- Host: Windows 11, CPU only, `dev` profile, rustc 1.100.1; `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_core -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_core skill_forge -- --test-threads=2` | 13 | 0 | 0 ignored; 110 filtered out |
| `cargo test -p elnath_client --bin elnath_client forge -- --test-threads=2` | 20 | 0 | 0 ignored; 1499 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, 0 findings) | 0 | 0 |

`contrasting_pairs_trade_raw_damage_against_efficiency_both_ways` covers all 12,096 slot sets. Of the 10,152 legal ones, 9,621 get a partner, each checked in both display orders against `compile_skill`.

## Callers checked

- `elnath_core::skill_forge::contrasting_efficiency_pair` and `CompiledSkill::base_efficiency`: the new core tests, and `live/panels/forge.rs`.
- Forge panel input and refresh: `contrasting_case_comparison_reveals_ratios_and_writes_nothing` opens, skips, answers either way, reveals and closes through key presses. The belt, disciplines, stamina and technique are unchanged, nothing is queued, and the simulation digest equals a twin client's that never compared. `/` still inscribes from inside the comparison.
- The existing forge panel, input ownership and zero-allocation refresh tests passed unchanged.

## Limitations

- CPU only. No GPU run, screenshot or human playtest, so the layout, clipping and discoverability of `Enter` are unchecked. No learning effect was measured.
- 531 legal slot sets have no partner within two changes of delivery, footwork and follow-up; the panel shows `---`.
- The new prompt and the `DMG`/`STA` labels are not localized (locale files were out of scope).
- Ratios use unconditional base damage; trigger bonuses are excluded. A player's discipline does not gate the comparison.
- The full workspace test suite and connected play were not run.
