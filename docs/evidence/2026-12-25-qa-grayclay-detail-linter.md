# Clean-room gray-clay prop and architecture detail linter

- Date: 2026-12-25 JST
- Tested commit: `9ed54356b76d0d0478c1794f5c12d836de686f40`
- Base: `origin/main` at `94645d3910886a651b5c870d6837d8bcd8920b35`
- Host: Windows, CPU only (offline pure Python standard library; no Rust or GPU build)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_lint_architecture_detail.py" -v` | 12 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B tools/audit_provenance.py` | pass, exit 0: 884 crates, 42 assets, 0 errors | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |

No Rust crates or shaders were modified; `cargo fmt`, `cargo clippy`, `cargo test`, and hidden Vulkan GPU runs were not run (`N/A` for an offline pure-Python QA tool).

## Per-slice gates (`docs/TOOL_RULESET.md` §3)

- **Domain Tool Alignment:** Pure Python stdlib CLI under `tools/`, reusing container/JSON/number helpers from `tools/validate_props.py` without modifying existing tools or adding dependencies.
- **Performance Pass:** `N/A` for 60 Hz runtime / GPU frame budgets (offline CLI only; zero Rust or shader changes; BLAKE3 simulation replay unaffected).
- **Good Coding Practices Pass:** Read-only file inspection (write-like CLI flags and asset-path `--json-out` targets refused, `--json-out` uses exclusive create), unit-named threshold constants (`_MM`, `_M`, `_M2`), strict input validation (caps, path-traversal blocking, cycle detection, NaN/Inf guards), clean `git diff --check`, `generate_architecture_map.py --check`, and `audit_provenance.py`.

## Callers checked

- `tools/lint_architecture_detail.py` (`main`, `lint_file`, `format_text_report`): command-line tool only; no runtime Rust caller. Exercised via both Python API and CLI (`--format text`, `--format json`, `--json-out`, `--lod`, `--warnings-as-errors`, and threshold overrides) in `tools/test_lint_architecture_detail.py`.
- Reused read-only helpers from `tools/validate_props.py` (`split_glb`, `parse_json`, `is_count`, `is_number`, `show`, `MAX_FILE_BYTES`, `FLOAT`, `UNIT_TOLERANCE`, `WIDTHS`).
- CI discovery in `.github/workflows/ci.yml` (`tools/test_*.py` loop under `python3 -I -B -m unittest discover -s tools -p "${test##*/}"`): matches the local `unittest discover` invocation.

## Limitations

- Tested primarily with synthetic glTF/GLB fixtures in `tools/test_lint_architecture_detail.py`; no dedicated architectural prop `.glb` assets exist in `assets/` on `origin/main` yet. (An ad-hoc pre-commit CLI smoke run on `assets/avatars/traveler-layered.vrm` decoded all 74,816 triangles and exited 1 with 6 degenerate triangles and `min.y = 6.00 mm`, as expected for an avatar rig rather than a grounded architectural prop.)
- No Rust build, hidden Vulkan GPU capture, or human playtest was run.
- External `.bin` buffers in `.gltf` files are limited to relative paths inside the `.gltf` parent directory; remote HTTP(S) URIs are intentionally rejected.
