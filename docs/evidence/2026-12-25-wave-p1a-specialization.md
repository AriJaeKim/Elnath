# Wave P1-A pure-integer specialization engine

- Date: 2026-12-25 JST
- Tested commit: `9f8ccb85e8435efba241b00a41085934e1758497`
- Base: `origin/feat/gate-0b-contract-freeze` at `b8df098b99d65c89c169aa96689ddb1ae1d7e2e1`
- Host: primary Windows 11 desktop (CPU-only, Rust debug assertions enabled; `RUSTC_WRAPPER=""`, `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_core --all-targets -- -D warnings` | pass (exit 0, 0 warnings) | 0 | 0 |
| `cargo test --locked -p elnath_core -- --test-threads=4` | 55 unit (14 in `specialization::tests`: 10 unit + 4 `proptest`), 0 doc-tests | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py` | pass (exit 0, 179 baseline findings across 133 runtime files; 0 findings in `specialization.rs` and `registry.rs`) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, 0 findings across tracked files) | 0 | 0 |

## Scope and Passes

- **Leaf module + tier cap alignment:** Added `crates/elnath_core/src/specialization.rs`, exported `pub mod specialization;` in `crates/elnath_core/src/lib.rs`, and bumped `MAX_CLASS_TIER` from `4` to `10` in `crates/elnath_core/src/registry.rs` (`MAX_SPECIALIZATION_CLASS_TIER` aliases `MAX_CLASS_TIER`; `builtin_rules_digest()` is unchanged).
- **Extended Dedication Curve (`Lv 1..=10`):** Pure-integer `DEDICATION_LEVEL_XP = [2, 5, 9, 14, 20, 30, 45, 65, 90, 120]` matching Gate 0B's 5-level MVP prefix identically; saturating `award_discipline_xp` rejecting zero/unknown discipline IDs and zero amounts.
- **Tier 1–10 Class Advancement (`ClassProgress`):** Free Tier-1 switching when `ActivityLock::None` (never resetting cooldowns or duplicating primitive grants), permanent Tier 2–10 advancement requiring parent class, non-empty reachable discipline dedication prerequisites (`1..=MAX_DEDICATION_LEVEL`), and explicit `confirm = true`, plus typed `SpecializationError` variants (`UnknownClass`, `MissingClassRequirements`, `ClassRequirementExceedsMaxDedication`, `MissingParentClass`, `InsufficientDisciplineLevel`, `ActivityLocked`, `ConfirmationRequired`, `AlreadyAtTier2Plus`).
- **Blind-review remediation:**
  1. **P1 empty Tier 2+ requirements:** `validate_specialization_registry`, `ClassProgress::validate_transition`, and `requirements_met` reject any Tier 2+ class definition with empty requirements or zero-level/unknown prerequisites (`SpecializationError::MissingClassRequirements`); verified by `tier2_plus_empty_requirements_rejected_by_validation_and_advancement`.
  2. **P1 production-valid Tier 1–10 fixture:** `extended_ten_tier_registry()` registers a 10-level Smithing curve (`max_level = 10`, `DEDICATION_LEVEL_XP`), passes `RulesRegistry::validate()`, `validate_specialization_registry()`, and JSON round-trip (`to_json` / `from_json`) without bypassing validation, and verifies full Tier 1 → Tier 10 advancement including the Tier 5 → Tier 6 level gate.
  3. **P2 permanent-lineage Tier-1 prerequisite check:** `ClassProgress::valid_with_rules` validates `parent_class.is_none()` and `requirements_met(...)` for every previously granted Tier-1 class outside `permanent_lineage`; verified by `permanent_lineage_validation_rejects_granted_tier1_missing_prerequisites`.
  4. **P2 unreachable class requirement cap:** `validate_specialization_registry`, `ClassProgress::validate_transition`, and `requirements_met` reject class requirements with `min_level > MAX_DEDICATION_LEVEL` (`SpecializationError::ClassRequirementExceedsMaxDedication`); verified by `class_requirement_above_max_dedication_level_is_rejected` using an 11-level custom discipline.
- **Dedication-Gated Off-Spec Parity (`DisciplineModifiers`):** Pure-integer `mastery_boost_bps` (`MAX_MASTERY_BOOST_BPS = 2_500`), `forge_discount_bps` (`MAX_FORGE_DISCOUNT_BPS = 2_000`), and `craft_band_bonus` (`MAX_CRAFT_BAND_BONUS = 2`) derived from `RulesRegistry` metadata where aligned specialists accelerate early while dedicated off-spec characters reach the exact same ceilings at Lv 10.
- **Bounded Focus Loadout & Synergies (`FocusLoadout`, `evaluate_synergies`):** 3-slot `Copy` loadout rejecting unknown/zero IDs, duplicates, and combat/craft respecs; deterministic pairwise synergy evaluation (`AlchemicalTempering`, `BattleForged`, `BotanicalDistillation`, `ProspectorSmelt`, `ElixirDuelist`, `FrontierTracker`, and zero-code-edit `DataDrivenResonance` verified on `DISCIPLINE_HAIRSTYLING` and a custom JSON-only `tailoring` discipline).
- **Performance & Good Coding Practices Pass:** Zero floating-point arithmetic, zero `HashMap`/`HashSet`, zero non-test `.unwrap()`/`.expect()`, stack-allocated `evaluate_synergies_stack` for zero-heap `compute_discipline_modifiers`, bounded deserializers on `ClassProgress`, and verified JSON omit-when-default vs strict positional binary round-trip across all unit and `proptest` suites.

## Callers checked

None outside `elnath_core::specialization::tests` — Wave P1-A is a disjoint leaf module; Integrator 1 wires `simulation/*`, `atlas.rs`, `elnath_net`, `elnath_client`, and the four documentation indexes.

## Limitations

- CPU-only unit and `proptest` verification within `elnath_core` only; workspace integration tests (`elnath_sim`, `elnath_net`, `elnath_client`), GPU/Vulkan runs, and human playtesting were not run in this leaf slice.
- Positional binary serde was verified with an in-module strict positional `serde` test codec (`is_human_readable() == false`) because `postcard` is not a dependency of `elnath_core`.
