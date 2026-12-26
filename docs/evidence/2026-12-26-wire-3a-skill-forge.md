# Live-Wiring Slice 3A: Skill Forge

- Date: 2026-12-26 JST
- Tested commit: `26f6c3c9495e630cae928d0758cae77d7a6cc806`
- Base: `origin/main` at `be88d90c11d812576fbecb6cf4a1f5418fc76b0a`
- Host: Windows x86_64, CPU debug/test profile (headless, no GPU)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -j 2 -p elnath_sim -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_sim --test techniques --test melee --test living_seam` | 41 (`techniques` 16, `melee` 20, `living_seam` 5) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- panels::forge dialogue::` | 20 (`panels::forge` 6, `dialogue::` 14) | 0 | 0 (866 filtered out) |
| `python -I -B tools/audit_locales.py` | pass (exit 0; 0 errors) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `git diff --check` and `git diff --check HEAD~1..HEAD` | pass (exit 0) | 0 | 0 |

The `elnath_sim` tests started on the commit before a final amendment. That amendment changed only one test in `crates/elnath_client/src/live/panels/forge.rs`; every `elnath_sim` file is identical.

## Callers checked

- `InscribeScroll` (`simulation/techniques.rs` through `simulation/step.rs`): refused at living rev 0. At rev 1 it checks the recipe, forge reach and discipline level before any change, then stores a `TechniqueScroll` in one belt slot. Tests: `rev_0_refuses_both_intents`, `inscription_refusals_change_nothing`, `a_catalyst_opens_at_its_discipline_level`, `inscribing_replaces_one_slot_and_survives_a_save`, `every_legal_combination_fits_the_belt_format` (10,152 legal and 1,944 illegal recipes).
- `UseTechnique`: compiles the belt scroll and starts the swing through the single `start_strike` entry in `simulation/melee.rs`. Hits land through the existing `CombatScratch::resolve` path. Tests: `inscribed_technique_uses_compiled_timing_and_damage`, `use_refusals_change_nothing`, `a_technique_needs_its_compiled_stamina`, `sanctuary_rejects_a_technique_in_flight`, `one_technique_hits_a_target_once_and_pushes_it_back`, `a_technique_locks_dodges_for_its_compiled_window`.
- Save and restore: `tampered_scroll_is_rejected_on_restore`, `tampered_swing_is_rejected_on_restore`, `a_swing_survives_a_save_on_every_tick_and_then_leaves_no_trace`, `an_ordinary_strike_saves_without_a_technique`.
- Forge panel (`crates/elnath_client/src/live/panels/forge.rs`): `X` opens it, `Z` picks a row, `;` and `'` change the value, `/` inscribes and `\` uses the technique, also with the panel closed. A search of `KeyCode` in the client found no other use of these keys. Tests: `forge_preview_equals_authority_result`, `forge_panel_submits_through_the_journal`, `a_technique_is_thrown_with_the_panel_closed`, `forge_panel_renders_ja_jp_and_skips_staged_qa`, `every_forge_name_is_translated`.
- `assets/locales/panels/forge.{en-US,ja-JP}.ftl`: 57 keys in each file, checked by `dialogue::` and `tools/audit_locales.py`.

## Performance & Good Coding Practices Pass

- **Performance:** steady combat ticks with a locked technique allocate nothing (`a_locked_technique_tracks_its_target_and_steady_ticks_do_not_allocate`), and neither does a steady panel refresh (`steady_state_forge_refresh_allocates_zero_heap`). A scroll is compiled when used, not on every tick of the swing.
- **Good coding practices:** there is one strike entry and one damage path. The preview and the authority call the same `compile_skill`. An idle `Fighter` still writes zero JSON bytes and `FighterView` is unchanged. Restore recompiles a saved swing and refuses numbers that do not match. The panel submits only through `QueuedIntent`, with no free text.

## Limitations

- **Parts of a compiled skill not applied yet:** conditional trigger bonuses, footwork displacement, catalyst effects, combo and guard cancels, and post-stagger immunity.
- **Borrowed values:** guard cost, pushback and hyper armor come from the ordinary strike of the same weight. Spacing, counter and punish multipliers scale compiled damage as they do for ordinary strikes.
- **Binary layout:** the new `Fighter` field changes the binary (postcard) layout of a saved fighter. JSON saves without a technique in flight are unchanged.
- **Not run:** the full workspace test suite, `sim_perf`, `atlas`, any GPU view and any human playtest.
- **Indexes:** `docs/FEATURE_CATALOG.md`, `docs/ARCHITECTURE_MAP.md`, `docs/SYSTEMS.md` and `docs/BACKLOG.md` are outside this slice's file scope and are left for the rollup.

## Review Fix Verification

Tested commit `8c9419692283e5b41ffec8a414554cbfcb08973c` on Windows x86_64, headless, with two Cargo jobs and debug info disabled in the dev and test profiles.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test -j 2 -p elnath_sim --test techniques --test melee --test living_seam` | 42 (17 techniques, 20 melee, 5 living_seam) | 0 | 0 |
| `cargo test -j 2 -p elnath_client --bin elnath_client panels::forge` | 7 | 0 | 0 ignored, 880 filtered out |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -j 2 -p elnath_sim -p elnath_client --bins --tests -- -D warnings` | pass (exit 0, 0 warnings) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, 0 findings) | 0 | 0 |
| `git diff --check` | pass (exit 0) | 0 | 0 |

- **P1** — `online_forge_shows_owner_belt_and_discipline_changes` renders an online owner snapshot without a solo journal. Slot 1 stays empty, slot 2 displays the inscribed thrust, and the Heavy Edge warning clears at Smithing level 2. The solo panel and zero-allocation refresh checks also passed.
- **P2** — Activation and restore use the same strike builder. `forged_ordinary_strikes_are_rejected_on_restore` round-trips both ordinary weights and rejects edits to damage, poise, hitstun, hitstop and whiff recovery. `tampered_swing_is_rejected_on_restore` also rejects a stripped technique with one active tick left.
- **Additional checks for rollup** — `python -I -B tools/generate_architecture_map.py --check` failed (exit 1, stale map). `python -I -B tools/audit_provenance.py` failed (exit 1, two mismatched Forge locale hashes across 58 assets and 898 crates). The supplied branch already had both discrepancies. Index and manifest updates remain outside these two review commits.
- **Limits** — Headless tests used a populated snapshot. No live server, GPU run or human playtest. Host CPU briefly exceeded 90% during concurrent workloads. The build was throttled and the gates ran sequentially.
