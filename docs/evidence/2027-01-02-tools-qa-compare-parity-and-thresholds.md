# Offline QA report & motion comparison parity, threshold, and hygiene fixes

- Date: 2027-01-02 JST
- Tested commit: d9eb276f562f7261504f5bac878f9cdbfa7157eb
- Base: origin/main at f24ef6efda4d0a5d35248211dffbb90ede511673
- Host: Windows 11 (`10.0.26300`), Python 3.14.7. Pure Python stdlib slice; no Rust build and no GPU run.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_compare_qa_reports.py" -v` | 19 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_compare_motion.py" -v` | 7 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_compare*.py" -v` | 26 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_secondary.py" -v` | 12 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | 0 | 0 |
| `git diff --check f24ef6efda4d0a5d35248211dffbb90ede511673..HEAD` | pass, exit 0 | 0 | 0 |

## Scope verified

- `tools/compare_qa_reports.py`:
  - **PR #262 `seeded` and `parity` coverage:** Added shared `_compare_parity` called by both `compare_qa_holdout` and `compare_render_qa` (checks `passed`, all 5 mismatch counters, `error` field, `beauty_geometry_sha256 == clay_geometry_sha256`, dropped/missing pairs, extra candidate-only failing pairs, and cross-run geometry hash drift notices) and full `seeded` comparison in `compare_qa_holdout` (missing `seeded`, `seeded.passed`, `seeded.shot.errors`, scalp/crown checks, and `yaw_deg`/`avatar_sha256` change warnings). When `seeded.yaw_deg` changes legitimately (e.g. `+17 -> +23`) and `holdout.rs` renames that parity pair (`yaw+17 -> yaw+23`), `_compare_parity` pairs baseline's seeded entry with candidate's renamed seeded entry and enforces all parity invariants without emitting a false missing-pair regression.
  - **Baseline-pinned pass thresholds:** `compare_render_qa` and `compare_qa_holdout` resolve `target_p95_ms`, `max_scene_px`, `min_shade_drop_pct`, `max_face_step`, `avatar_px_per_tie`, all nine `look.limits` keys (`clipped_pct`, `near_black_pct`, `face_contrast`, `slide_m`, `no_light`, `base_drop_pct`, `sparkle_pct`, `badge_geometric_gap_px`, `avatar_pan_px`), and `qa-holdout` `min_ratio_pct`/`min_mirror_dice_pct` from the baseline report (falling back to strict Rust constants) instead of trusting candidate-supplied limits. Relaxing any threshold emits `REGRESSION` (or `WARN` with `--allow-threshold-relaxation`), while measurement checks always remain pinned to the baseline/default limits.
  - **`look.lamp_highlight` and `qa-holdout` pair ratio/Dice checks:** `_compare_render_look` inspects `look.lamp_highlight` (rejecting removal/dropped cases and enforcing pinned `no_light` and `slide_m` limits for Midday and Dusk); `compare_qa_holdout` evaluates `area_ratio_pct`, `median_width_ratio_pct`, `height_ratio_pct`, and `mirror_dice_pct` directly against pinned `min_ratio_pct`/`min_mirror_dice_pct`.
  - **Rust-matched soft-tissue budget gate:** `compare_render_qa` always evaluates `soft_tissue[].visible_px` against the avatar-pixel tie budget (`visible_px * avatar_px_per_tie <= avatar_px`) regardless of baseline delta (so `900 -> 800` over budget `200` remains a `REGRESSION`), enforces hard zero limits on `holes_px` and `control_differing_px`, and does not fail healthy runs for within-budget `visible_px`, `differing_px`, or `max_channel_delta` drift.
  - **Input hardening and additional blind spots:** `load_json_report` rejects duplicate JSON keys (`object_pairs_hook`), rejects symlinks, and enforces `MAX_REPORT_BYTES` via a single bounded `fh.read(MAX_REPORT_BYTES + 1)` read; `compare_report_objects` enforces matching supported `schema_version`; candidate-only extra failing entries are inspected across `qa-suite` shots, `qa-holdout` shots/pairs, `render-qa` `timing`/`holes`/`soft_tissue`/`scenes`, and `motion-qa` `angles`; `compare_render_qa` inspects `look` (`pan_sparkle_pct`, `wall_foot_beyond_open_pct`, `play`, `portraits`, `avatar_pan`, `lamp_highlight`, empty `{}`), `soft_tissue`, and `pose_effect_px`; `CRITICAL_SCENE_KEYS` includes `visible_outlines`; typed indexers reject `None`/missing keys instead of stringifying; `--json-out` uses exclusive creation (`"x"`) unless `--overwrite` is passed and refuses symlinks.
- `tools/compare_motion.py`:
  - Added finite non-negative validation (`finite_number`, `finite_nonneg`, `finite_vec3`) for `minimum_body_gpu_gap_mm`, `gpu_gap_mm`, `gpu_inward_mm`, opposite-patch coordinates, and cloth clearances; required non-empty `table_sha256`, `manifest_sha256`, `build_sha`, `avatar_sha256`, and `atlas_digest`; enforced all six contact pair totals remain `0` when `regional_contacts` is `False`; validated `regional` (plus nested `samples`/`traces`/`cloth`) as `dict` before `.get()` and caught `RecursionError` in `load_report`/`main` so malformed JSON (`"regional": null`, `"regional": []`, deeply nested JSON) exits `2` cleanly with no traceback; added bounded/symlink-safe/duplicate-key-rejecting `load_report`.
- `tools/test_compare_qa_reports.py` (19 tests) and `tools/test_compare_motion.py` (7 tests) cover every fix and CLI exit code (`0`, `1`, `2`), while `tools/test_secondary.py` (12 tests) confirms backward compatibility with the existing `compare_motion.py::compare` caller.
- Documentation indexes updated (`docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`) and `docs/ARCHITECTURE_MAP.md` verified current.

## Callers checked

- No runtime callers in `elnath_client`, `elnath_server`, `elnath_sim`, `elnath_net`, `elnath_worldgen`, or `elnath_core`.
- Offline test caller `tools/test_secondary.py` (`compare_motion.py::compare`): 12 passed, 0 failed.
- CLI subprocess callers tested directly in `tools/test_compare_qa_reports.py` and `tools/test_compare_motion.py`: 26 passed, 0 failed.

## Limitations

- Pure Python stdlib slice: no Cargo build, no Rust test execution, no hidden Vulkan GPU capture run, and no human playtest were run.
- Verified with synthetic JSON fixtures matched to `crates/elnath_client/src/{holdout.rs,render_qa.rs,render_qa/parity.rs,look.rs}`; not executed against live RTX 2080 Ti capture folders in this slice.
- Symlink rejection is verified via mocked `Path.is_symlink` on Windows without elevated symlink privilege.
