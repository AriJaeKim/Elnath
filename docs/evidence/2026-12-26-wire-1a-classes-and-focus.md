# Live-Wiring Slice 1A: Classes & Focus

- Date: 2026-12-26 JST
- Tested commit: `f0ff37cfa28e55f6436c5b9f5261037a08043f80`
- Base: `origin/main` at `66dfda26307ff2d432a1ab8a667c44a36a060646` + `origin/feat/wire-s0-sim-seam` at `a83ecfdee72ab031c1b2eeb06fb153bf6af81358`
- Host: Windows x86_64, CPU debug/test profile (headless, no GPU)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_sim -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_sim --test progression --test living_seam` | 10 (5 `living_seam`, 5 `progression`) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_sim --lib -- atlas::tests` | 5 | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- panels::focus --test-threads=4` | 3 | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- bundles_match_and_every_message_renders --test-threads=4` | 1 | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- the_bar_stays_on_its_plate_and_clear_of_the_others --test-threads=4` | 1 | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0; 25 keys in `focus.en-US.ftl` & `focus.ja-JP.ftl`, 0 errors) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `git diff --check HEAD~2..HEAD` | pass (exit 0) | 0 | 0 |

## Callers checked

- `crates/elnath_sim/src/simulation/progression.rs`, `craft.rs`, `simulation/step.rs`: wired `AdvanceClass` and `SetFocus` at `living_rev >= 1` (keeping the rev-0 `NOT_YET_IMPLEMENTED` gate intact), `ActivityLock::from_flags` checks against active combat/duel and active craft session, `progression::award` wrapping `award_discipline_xp` for slices 1B and 2A, and +1 discipline XP on plain `Gather`/`Craft` completions only when `living_rev >= 1` without applying `compute_discipline_modifiers` to plain `Craft`. Verified by all 5 acceptance tests in `crates/elnath_sim/tests/progression.rs` and all 5 S0 tests in `crates/elnath_sim/tests/living_seam.rs`.
- `crates/elnath_sim/src/atlas.rs` and `crates/elnath_sim/src/simulation/persist.rs`: propagated `atlas.living_rev` to all loaded regions on `enable_living()` and to every region subsequently loaded, generated, restored, or entered via a border crossing while omitting `living` in `RegionDelta` and `EncodedDelta` when `living` holds nothing except `rev`. Verified by `class_and_focus_survive_save_and_border_crossing`, `atlas::tests` (5 passed), and untouched `living_seam.rs` (5 passed).
- `crates/elnath_client/src/live/panels/focus.rs` and `assets/locales/panels/focus.{en-US,ja-JP}.ftl`: implemented the `P`-toggled Focus & Class panel showing current class, three focus slots, and XP to next dedication level, enforcing two-press confirmation with a permanent-loss warning for Tier 2+ transitions, and submitting strictly through `QueuedIntent`. Verified by `panels::focus` (3 passed, including `focus_panel_submits_through_the_journal` and `steady_state_focus_refresh_allocates_zero_heap`), `bundles_match_and_every_message_renders`, `the_bar_stays_on_its_plate_and_clear_of_the_others`, and `tools/audit_locales.py`.

## Performance & Good Coding Practices Pass

- **Performance:** `progression::award_completed` short-circuits immediately at `living_rev == 0` and performs zero heap allocations on every tick. `focus::refresh` caches a stack-only `PanelSnapshot` and returns early when closed or unchanged, verified to allocate `0` heap bytes across 60 steady-state frames (`steady_state_focus_refresh_allocates_zero_heap`). Rev-only `LivingRegion` states add 0 bytes to `RegionDelta` and `EncodedDelta`, preserving dormant region memory/wire budgets.
- **Good coding practices:** `check_advance_class` and `check_set_focus` validate against clones before any mutation and surface `SpecializationError::as_str()`, guaranteeing rejected intents mutate nothing (`rejected_class_change_mutates_nothing`). `focus::input` and `focus::refresh` read `Option<Res<RegionJournal>>` so online sessions without a solo journal never panic, close cleanly when the customizer opens, skip spawning in staged QA runs, and keep `en-US`/`ja-JP` pure-ASCII Fluent parity with `hud::fit`-safe row lengths.

## Limitations

- `CLASS_BLADESMITH` (Tier 2) requires `DISCIPLINE_COMBAT` Lv 1 in addition to `DISCIPLINE_SMITHING` Lv 2; because live combat XP is wired in Slice 2A, Bladesmith remains unreachable through live gameplay until Slice 2A lands (verified here via checkpoint-seeded `DISCIPLINE_COMBAT` XP in `permanent_class_needs_confirmation` and `focus_panel_submits_through_the_journal`).
- All checks were CPU-only headless test runs; no GPU renderer run or human playtest was performed.
- Workspace index files (`docs/FEATURE_CATALOG.md`, `docs/ARCHITECTURE_MAP.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) and `live.rs` were intentionally left untouched for integrator rollup ownership.
