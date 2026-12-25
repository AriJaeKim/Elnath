# Offline QA report regression diff tool

- Date: 2026-12-25 JST
- Tested commit: e474e387b79c2090a4e2575f6075a3e4cd3d4ffb
- Base: origin/main at 94645d3910886a651b5c870d6837d8bcd8920b35
- Host: Windows 11, AMD Ryzen 7 7800X3D 8-Core Processor, Python 3.14.7. Pure Python stdlib only; no GPU run and no Rust build.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_compare_qa_reports.py" -v` | 8 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass, exit 0 | 0 | 0 |

## Scope verified

- `tools/compare_qa_reports.py`: pure Python stdlib offline comparator for `--baseline <dir_or_json>` vs `--candidate <dir_or_json>` covering Elnath's `--qa-suite` (`qa_report.json` schema 2), `--qa-holdout` (`qa_report.json` mode `qa-holdout`), `--render-qa` (`render_report.json`), and `--motion-qa` (`motion_report.json`) schemas.
  - Hard fails (exit `1`) on BLAKE3 replay digest drift (`replay_digest`, `atlas_digest`, per-sample `samples[].replay_digest`), frame-time `p50_ms` / `p95_ms` regressions exceeding `--max-frame-regression-pct` (default `10.0%`) or exceeding `target_p95_ms` on optimized runs, foot-slide / joint-continuity regressions, crossed-layer regressions (`soft_tissue.layers.crossed`, `least_open_share`, `regional.cloth.min_layer_gap_mm`, `min_cloth_body_gap_mm`), scalp-exposure regressions (`scalp.exposed_vertices`, `scalp.ratio`, `crown_patch_px`, `"exposed scalp"`), prepass holes, and candidate failure flags.
  - Emits a concise GitHub-Flavored Markdown diff table by default, supports `--json` and `--json-out <path>`, and exits `0` on pass, `1` on regression, and `2` on malformed JSON / invalid CLI / schema mismatch errors.
- `tools/test_compare_qa_reports.py`: 8 unit tests covering identical reports across all schemas and directory mode, BLAKE3 replay digest drift, frame-time regression and configurable thresholds, foot-slide / crossed-layer / scalp-exposure regressions, improved metrics, malformed JSON and input error handling, missing candidate reports, and real subprocess exit codes (`0`, `1`, `2`).

## Callers checked

None in the game binaries. `tools/compare_qa_reports.py` is an offline developer and CI CLI comparing JSON reports emitted by `elnath_client`. Real CLI subprocess invocation is tested in `tools/test_compare_qa_reports.py`, which CI executes via `tools/test_*.py` discovery.

## Limitations

- Verified on Windows 11 with synthetic JSON fixtures matched to `crates/elnath_client/src/qa.rs`, `holdout.rs`, `render_qa.rs`, `motion_qa.rs`, `secondary/cloth.rs`, and `secondary/soft_tissue.rs`; not yet executed against live Vulkan capture directories from an RTX 2080 Ti run.
- Pure Python stdlib slice: no Rust build, no hidden GPU run, and no human playtest apply.
- Shared documentation indexes (`docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were not edited in this parallel slice to keep wave rollup merges conflict-free.
