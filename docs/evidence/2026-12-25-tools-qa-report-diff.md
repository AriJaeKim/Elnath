# Offline QA report regression diff tool

- Date: 2026-12-25 JST
- Tested commit: ed797f50ff97374c8d6d33a2676fa667eb22ef04
- Base: origin/main at 94645d3910886a651b5c870d6837d8bcd8920b35
- Host: Windows 11, AMD Ryzen 7 7800X3D 8-Core Processor, Python 3.14.7. Pure Python stdlib only; no GPU run and no Rust build.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_compare_qa_reports.py" -v` | 10 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass, exit 0 | 0 | 0 |

## Scope verified

- `tools/compare_qa_reports.py`: pure Python stdlib offline comparator for `--baseline <dir_or_json>` vs `--candidate <dir_or_json>` covering Elnath's `--qa-suite` (`qa_report.json` schema 2), `--qa-holdout` (`qa_report.json` mode `qa-holdout`), `--render-qa` (`render_report.json`), and `--motion-qa` (`motion_report.json`) schemas.
  - Hard fails (exit `1`) on BLAKE3 replay digest drift (`replay_digest`, `atlas_digest`, per-sample `samples[].replay_digest`), frame-time `p50_ms` / `p95_ms` regressions exceeding `--max-frame-regression-pct` (default `10.0%`) or exceeding `target_p95_ms` on optimized runs, gait/motion continuity regressions, crossed-layer regressions, scalp-exposure regressions (`scalp.exposed_vertices`, `scalp.ratio`, `crown_patch_px`, `"exposed scalp"`), prepass holes, shading regressions, candidate failure flags, and **dropped measurements, missing/null fields, or `true -> null` verdicts** (`failures`, `holes`, `holes[].holes_px`, `soft_tissue`, `soft_tissue[].holes_px`, `scenes`, `scenes[].visible_px`, `body_shade`, `face_shade`, `look`, `regional`, `regional.cloth`, `soft_tissue.layers`, `soft_tissue.layers.crossed`, `joint_continuity`, `joint_continuity.<clip>.passed`, `joint_continuity_pass`, `tune_pass`, `holdout_pass`, `framing`, and per-sample `samples[].solver`, `samples[].solver.max_length_error_mm`, and `samples[].solver.invalid`).
  - Motion schema alignment: Elnath's Rust `motion_report.json` records gait/leg continuity under `joint_continuity` (`peak_jump.legs.radps`, `peak_jump.body.radps`, `seam_step_deg`, `joint_continuity_pass`) and layer crossings under `soft_tissue.layers.crossed` / `least_open_share` and `regional.cloth.min_layer_gap_mm` / `min_cloth_body_gap_mm` (dead top-level `foot_slide` / `crossed_layers` keys removed); `samples[].solver` fields are compared sample by sample so dropping a field from one sample cannot be hidden by another sample.
  - Warns (`WARN` rows, `## Warnings`, JSON `warnings`) on mismatched `render-qa` metadata (`optimized`, `part`, `adapter`, `avatar_sha256`).
  - Validates element types before dict key lookups, catches `OverflowError` (`10**400`), `RecursionError`, and `OSError` (including unwritable `--json-out` on both normal and error paths), and maps any unexpected error in `main()` to exit `2` (never `1`).
- `tools/test_compare_qa_reports.py`: 10 unit tests covering identical reports across all schemas and directory mode, BLAKE3 replay digest drift, frame-time regression and configurable thresholds, joint-continuity / crossed-layer / scalp-exposure regressions, improved metrics, dropped sections and `true -> null` verdicts exiting `1`, all 8 removed/null candidate field cases (`holes[].holes_px`, `soft_tissue[].holes_px`, `scenes[].visible_px`, `soft_tissue.layers.crossed`, `joint_continuity.session.passed`, per-sample `samples[].solver.max_length_error_mm` & `samples[].solver.invalid`, and omitted `failures`) exiting `1`, `render-qa` metadata mismatch warnings, malformed JSON / non-dict entries / `10**400` / deep JSON / unwritable `--json-out` exiting `2`, missing candidate reports, and real CLI subprocess exit codes (`0`, `1`, `2`).

## Callers checked

None in the game binaries. `tools/compare_qa_reports.py` is an offline developer and CI CLI comparing JSON reports emitted by `elnath_client`. Real CLI subprocess invocation is tested in `tools/test_compare_qa_reports.py`, which CI executes via `tools/test_*.py` discovery.

## Limitations

- Verified on Windows 11 with synthetic JSON fixtures matched to `crates/elnath_client/src/qa.rs`, `holdout.rs`, `render_qa.rs`, `motion_qa.rs`, `secondary/cloth.rs`, and `secondary/soft_tissue.rs`; not yet executed against live Vulkan capture directories from an RTX 2080 Ti run.
- Pure Python stdlib slice: no Rust build, no hidden GPU run, and no human playtest apply.
- Shared documentation indexes (`docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were not edited in this parallel slice to keep wave rollup merges conflict-free.
