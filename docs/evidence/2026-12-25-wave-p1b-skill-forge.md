# Wave P1-B · Pure-integer Skill Forge AST, balance compiler, and TechniqueScroll

- Date: 2026-12-25 JST
- Tested commit: `c27f72b9eafb97cb12735f8abffa653774b60157`
- Base: `origin/feat/gate-0b-contract-freeze` at `b8df098b99d65c89c169aa96689ddb1ae1d7e2e1`
- Host: Windows 11 x86_64 (CPU-only, debug assertions enabled; `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

## Commands

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_core --all-targets -- -D warnings` | pass (exit 0, 0 warnings) | 0 | 0 |
| `cargo test --locked -p elnath_core -- --test-threads=4` | 52 (0 doc-tests) | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py` | pass (exit 0; 133 runtime files, 179 total findings, 0 new findings; 0 in `skill_forge.rs`) | 0 | 11 test-only files skipped by linter |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, 0 findings) | 0 | 0 |

## Behavior and coverage

- **5-Slot Composable `SkillRecipe` AST (`crates/elnath_core/src/skill_forge.rs`):** Persisted `SkillRecipe` (`Delivery` 7, `Footwork` 6, `Trigger` 6, `Catalyst` 12 mapped to unlocking `DisciplineId`s in `RulesRegistry` across all 5 MVP disciplines including data-only `DISCIPLINE_HAIRSTYLING` via `SilkRibbonSnare`, and `FollowUp` 4) plus maker-stamped `TechniqueScroll` bound to `RulesDigest`, `Maker`, and a persisted canonical BLAKE3 `scroll_digest` covering every persisted field. `CompiledSkill` intentionally omits `Serialize`/`Deserialize` so only source recipes and scrolls are ever persisted.
- **Deterministic Pure-Integer Balance Compiler (`compile_skill`):** Allocation-free, panic-free, float-free compiler enforcing 60 Hz frame bounds (`startup_ticks` `3..=30`, `active_ticks` `2..=8`, `recovery_ticks` `8..=36`), locked dodge-cancel punish windows (`>= 4` Light `base_damage <= 18`, `>= 6` Heavy `base_damage > 18`), `stamina_cost` `45..=360` on the `600` scale, `base_damage <= 36`, exact integer cross-multiplied `MAX_DPS_PERMILLE = 38_000` and `MAX_DAMAGE_PER_100_STAMINA = 25_000`, mandatory post-stagger immunity gap (`stagger_ticks < cooldown_ticks`), recursive-trigger rejection (`OnParryCounter` + `GuardPulse`/`GuardFlow`, `OnDodgeCancel` + `FeintStep`/`QuickStepOut`, `ComboFinisher` + `ComboLink`), and the Execution-Paid Complexity Dividend (`conditional_bonus_damage` / `conditional_poise_bonus` strictly separated from unconditional `base_damage`).
- **Blind-Review Hardening (`c27f72b9eafb97cb12735f8abffa653774b60157`):**
  1. Persisted and verified `TechniqueScroll::scroll_digest` across `inscribe`, `validate`, `validate_with_digest`, `to_json`, `from_json`, `to_canonical_bytes`, and `from_canonical_bytes` (`ForgeError::ScrollDigestMismatch`), with explicit mutation tests for every persisted field (`version`, `recipe.schema`, `recipe.name`, all 5 slots, `maker_id` Actor/Resident/seed/x/z/slot/variant-swap, `tick_inscribed`, `rules_digest`, and `scroll_digest`) in both JSON and canonical binary codecs.
  2. Repaired dependent primitive and class definitions in all negative `RulesRegistry` test fixtures (`trimmed`, `low_smith`, `no_combat`, and `alt_reg`) and asserted `registry.validate().unwrap()` before exercising each fixture.
  3. Added private `#[serde(deny_unknown_fields)]` wire types (`strict_maker_serde`) on `TechniqueScroll::maker_id` so unknown JSON fields are rejected at outer `TechniqueScroll`, nested `SkillRecipe`, nested resident `LotId`, and deeply nested `RegionId` levels.
- **Curated Signature Skill:** `signature_bladesmith_crescent()` (`WideCleave` + `SidestepArc` + `ChargeHold` + `HeavyEdge` + `GuardFlow`) compiles through `compile_skill` as a Heavy Bladesmith skill (`DISCIPLINE_SMITHING` min level 2, 24-tick rhythmic startup, conditional charge bonus).
- **Exhaustive & `proptest` Verification:** `elnath_core` unit suite passed 52/52 tests (11 in `skill_forge::tests`), including:
  - `exhaustive_all_12096_combinations_satisfy_every_cap_and_invariant`: verified all `7 * 6 * 6 * 12 * 4 = 12,096` combinations (`10,152` valid compiled skills, `1,944` recursive-trigger rejections, 0 panics, 0 cap violations, 0 stunlocks, 0 illegal cancel-window bypasses, exact deterministic equality).
  - 7 targeted unit tests (`signature_bladesmith_crescent_compiles_and_matches_bladesmith_identity`, `every_catalyst_maps_to_registered_discipline_and_rejects_missing`, `recursive_trigger_combinations_are_rejected_cleanly`, `technique_scroll_validates_digest_version_and_rejects_tampering`, `technique_scroll_rejects_every_persisted_field_mutation_in_json_and_binary`, `technique_scroll_rejects_unknown_json_fields_at_outer_and_nested_levels`, `malformed_recipes_and_scrolls_are_rejected`).
  - 3 `proptest!` suites (`proptest_skill_recipe_json_and_canonical_binary_roundtrip`, `proptest_technique_scroll_roundtrip_and_digest_validation`, `proptest_malformed_recipe_and_scroll_inputs_never_panic`).

## Callers checked

None. This slice is a strictly disjoint leaf module (`elnath_core::skill_forge`) exported via `pub mod skill_forge;` in `crates/elnath_core/src/lib.rs`; Integrator 1 wires simulation, network, and client callers and refreshes the project indexes.

## Limitations

- Leaf crate verification only (`elnath_core`); workspace simulation/net/client callers are not yet wired into `compile_skill` or `TechniqueScroll`.
- No GPU capture run or human playtest was performed (CPU-only pure-integer library slice).
