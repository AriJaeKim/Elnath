# Tools static-audit false-negative fixes, Windows path hardening and architecture map speedup

- Date: 2026-12-31 JST
- Tested commit: `b2ce2521df302c74d13f0b5535905a4dcf59aefc`
- Base: `origin/main` at `889939501fa0e3117b5be67e1d86a2827dfb63b8`
- Host: Windows 11 x86_64, Python 3.14 (pure Python and docs only; no Cargo build, GPU or Blender run)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -E -P -B -m unittest discover -s tools -p "test_*.py"` | 516 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p <each non-Pillow test_*.py>` (26 files) | 512 | 0 | 1 file (`test_textures.py`, 4 tests, requires Pillow outside `-I`) |
| `python -I -B tools/audit_shaders.py --self-test` | pass (exit 0; 15 repo shaders) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 898 crates, 60 assets, 39 SPDX) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0; current) | 0 | 0 |
| `git diff --check 88993950..HEAD` | pass (exit 0) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

## Performance and parity measurements

### `tools/generate_architecture_map.py` (3-run wall-clock timing on same workspace)

| Revision | Runs (ms) | Median (ms) | Output bytes | Output SHA-256 |
|---|---|---|---|---|
| Before (`origin/main` `889939501fa0e3117b5be67e1d86a2827dfb63b8`) | `10560.89`, `10114.35`, `9625.53` | `10114.35` | `2295375` | `6031f5c44a8beb8e7bbc3f75152aef4f2fd584bbe1ee27592388bfc7d3169c2a` |
| After (`b2ce2521df302c74d13f0b5535905a4dcf59aefc`) | `5025.23`, `4832.06`, `4347.90` | `4832.06` | `2295375` | `6031f5c44a8beb8e7bbc3f75152aef4f2fd584bbe1ee27592388bfc7d3169c2a` |

- Speedup: **2.09×** (`-52.2%` median wall-clock time; `cProfile` call count dropped from `35,726,497` to `6,192,047` prior to the final `match_delim`/`_visible_base` pass).
- Byte parity: `docs/ARCHITECTURE_MAP.md` is byte-identical before and after (`2,295,375` bytes, SHA-256 `6031f5c44a8beb8e7bbc3f75152aef4f2fd584bbe1ee27592388bfc7d3169c2a`).
- `tools/audit_privacy.py` binary probe: verified via unit test spy to read at most `8192` bytes before skipping binary files instead of reading full binary assets into memory.
- `tools/validate_props.py` normals check: streams normals via `struct.Struct("<3f").iter_unpack(span)` without allocating three strided `array("f")` slice copies.
- `tools/audit_shaders.py`: `strip_comments` jumps via `src.find("/", i)` and slice joins; baseline false-negative check confirmed `origin/main` returned `pass` for both shadowed module `const` in math-domain checks and loop-body `discard;` before `textureSample()`, both of which now fail cleanly.

## Mandatory per-slice gates

- **Domain Tool Alignment:** Standard-library Python only; updates the locked canonical developer tools (`tools/audit_shaders.py`, `tools/audit_privacy.py`, `tools/audit_provenance.py`, `tools/validate_props.py`, `tools/lint_layers.py`, `tools/generate_architecture_map.py`) with zero new dependencies.
- **Performance Pass:** Runtime Rust/GPU budgets N/A (pure Python and docs only; zero Rust/Cargo changes). Tool-level before/after wall-clock and allocation reductions recorded above.
- **Good Coding Practices Pass:** Reuses `_apply_local_decl` and `_split_top_level_semis` in `audit_shaders.py`, named byte-budget/struct constants (`BINARY_PROBE_BYTES`, `VEC3_FLOAT`), zero Rust simulation changes, clean `git diff --check`, and all 516 `tools/` unit tests passing.

## Callers checked

- `.github/workflows/ci.yml`: calls `tools/generate_architecture_map.py --check`, `tools/audit_privacy.py`, `tools/audit_provenance.py`, and isolated `python -I -B` `unittest` discovery over all non-Pillow `tools/test_*.py` files — all exercised above and passed.
- `tools/rollup_merge.json`: calls `tools/generate_architecture_map.py` (`--check`) and `tools/audit_provenance.py` — both exercised directly and via `tools/test_rollup_merge.py` (22 passed).
- `tools/dev_fast.py`: invokes `tools/audit_shaders.py` — exercised via `tools/test_dev_fast.py` (19 passed) and `tools/audit_shaders.py --self-test`.
- `tools/lint_architecture_detail.py`, `tools/optimize_meshes.py`, `tools/patch_vrm_metadata.py`: import `validate_props` — exercised via `tools/test_lint_architecture_detail.py` (12 passed), `tools/test_optimize_meshes.py` (36 passed), and `tools/test_patch_vrm_metadata.py` (9 passed).
- Direct test suites for all six modified scripts: `test_audit_shaders.py` (31), `test_audit_privacy.py` (9), `test_provenance_audit.py` (24), `test_validate_props.py` (37), `test_lint_layers.py` (19), `test_architecture_map.py` (11).

## Limitations

- Pure Python and documentation slice; no `cargo test`, `cargo clippy`, Vulkan GPU run, Blender run, or human playtest was executed.
- External `glTF-Validator` and `sculta` binaries are not installed in this environment; `validate_props.py` and `lint_layers.py` CLI integration remains covered by offline mocked tests plus real `shutil.which` CWD-shadowing tests using temporary `.cmd` executables.
- `tools/test_textures.py` (4 tests) requires Pillow and ran under `python -E -P -B` rather than `python -I -B` (matching CI's `architecture-map` job exclusion).
