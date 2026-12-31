# Tools audit follow-up hardening (PR #230 review follow-ups)

- Date: 2026-12-31 JST
- Tested commit: `3aa19e4e908f1b6d69b57b8cf22b1f487c8b8410`
- Base: `origin/main` at `d93610949ade649ca4d1aa5fbda03fe810ced4e5`
- Host: Windows 11 x86_64, Python 3 (pure Python and docs only; no Cargo build, GPU or Blender run)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -E -P -B -m unittest discover -s tools -p "test_*.py"` | 521 | 0 | 0 |
| `python -I -B tools/audit_shaders.py --self-test` | pass (exit 0; 15 repo shaders) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 898 crates, 60 assets, 39 SPDX) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0; current) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

## Summary of verified changes

- **`tools/audit_shaders.py` (`test_audit_shaders.py`):**
  - Tracks unconditional loop top-level `break;` / `return` exits and enclosing-loop `continue;` statements to compute the loop back-edge compile-time guard, preventing false-positive `discard-uniformity` reports on single-iteration `loop { let c = dpdx(x); if c < 0.0 { discard; } break; }` patterns while keeping hazards with `continue;`, conditional `if done { break; }`, `@if`-guarded `break;`, `continuing { break if ... }`, and outer loops containing inner `break;` flagged.
  - Drops `is_const and` on `ambiguous_cond` in `_apply_math_local_decl` so conditional `let` redeclarations (`const X: f32 = -1.0; @if(A) let X = saturate(u); return sqrt(X);` and `@if(A) let x = u; @else let x = saturate(u); return sqrt(x);`) invalidate math-domain bounds properly.
  - Confirmed `python -I -B tools/audit_shaders.py --self-test` passes across all 15 repository shaders.
- **`tools/validate_props.py`, `tools/lint_layers.py`, `tools/_win_which.py` (`test_validate_props.py`, `test_lint_layers.py`):**
  - Streams per-component `min`/`max` extrema incrementally for padded integer matrix accessors (`MAT2`/`MAT3` with `col_stride != col_bytes`) in $O(\text{width})$ memory instead of accumulating all decoded elements into a Python list and slicing per axis; verified on padded `MAT2 BYTE` (with interleaved `byteStride`) and `MAT3 SHORT` fixtures.
  - Extracted the shared Windows CWD-safe executable lookup (`non_cwd_path_entries`, `resolve_non_cwd_binary`) into `tools/_win_which.py`, imported cleanly under both `python -I -B` and `python -E -P -B` by `validate_props.py` and `lint_layers.py`.
- **`tools/audit_privacy.py` (`test_audit_privacy.py`):**
  - Hardened `local-unc-user-path` with `(?<!\b[A-Za-z]:)(?<![\w\\])\\{2,}(?:\?\\+UNC\\+)?` so drive-prefixed and word-prefixed escaped non-profile paths (`D:\\Projects\\Users\\widget`, `"D:\\Projects\\Users\\widget"`, `D:\\\\Projects\\\\Users\\\\widget`, `foo\\bar\\Users\\widget`, `foo\\\\bar\\\\Users\\\\widget`, `D:\Projects\Users\widget`) do not false-positive, while true UNC (`\\<host>\Users\<user>`), admin-share (`\\<host>\<drive>$\Users\<user>`), colon-prefixed UNC (`path:\\<host>\Users\<user>`, `file:\\<host>\Users\<user>`, `path:\\<host>\<drive>$\Users\<user>`), raw extended UNC (`\\?\UNC\<host>\Users\<user>`, `\\?\UNC\<host>\<drive>$\Users\<user>`, `path:\\?\UNC\<host>\Users\<user>`), and JSON-escaped UNC/extended UNC (`"\\\\<host>\\Users\\<user>"`, `"\\\\?\\UNC\\<host>\\Users\\<user>"`) all fail as `local-unc-user-path`.
- **`tools/generate_architecture_map.py` (`test_architecture_map.py`):**
  - Removed unused dead `RAW_STR_RE`.
  - Preserved true workspace order in `Workspace._visible_by_name` via `self._fn_order` when merging file-local `extras` with cached `base` entries; verified with a `bin` file preceding a `lib` file sharing a method name.
  - Updated `test_architecture_map.py` byte-parity test to compare `read_bytes()` directly; confirmed `docs/ARCHITECTURE_MAP.md` is byte-identical (`2,297,932` bytes, SHA-256 `9c0b3e6fb7817ab3b16e3122d77e417bb86cd2fe4cf3b1156acb13da28b0bdfe`).
- **Docs (`docs/SYSTEMS.md`, `docs/FEATURE_CATALOG.md`, `docs/BACKLOG.md`):**
  - Fixed reverse-BFS wording to "reverse BFS from each binary `main`", documented the explicit `KHR_mesh_quantization` FLOAT (`5126`) rejection policy for `POSITION`/`NORMAL`/`TANGENT`, and synced developer-check indexes including the hardened UNC drive-prefix exclusion and extended UNC coverage.

## Mandatory per-slice gates

- **Domain Tool Alignment:** Standard-library Python only; hardens the locked canonical `tools/` scripts with one tiny shared helper (`tools/_win_which.py`) and zero new dependencies.
- **Performance Pass:** Runtime Rust/GPU budgets N/A (pure Python and docs only; zero Rust/Cargo edits). Padded integer matrix bounds checking reduced from $O(\text{count} \times \text{width})$ list + slice allocations to $O(\text{width})$ streaming extrema; `_visible_by_name` merges only colliding names via Timsort over already-ordered runs.
- **Good Coding Practices Pass:** Eliminates duplicated Windows CWD-safe `PATH` lookup between `validate_props.py` and `lint_layers.py`, removes dead `RAW_STR_RE` and unused `os` import, uses raw `read_bytes()` for exact byte-parity checks, passes `git diff --check`, and passes all 521 `tools/` unit tests.

## Callers checked

- `.github/workflows/ci.yml`: runs `tools/generate_architecture_map.py --check`, `tools/audit_privacy.py`, `tools/audit_provenance.py`, and `unittest` discovery over `tools/test_*.py` — exercised above.
- `tools/dev_fast.py` (`test_dev_fast.py`), `tools/rollup_merge.py` (`test_rollup_merge.py`), `tools/lint_architecture_detail.py` (`test_lint_architecture_detail.py`), `tools/optimize_meshes.py` (`test_optimize_meshes.py`), `tools/patch_vrm_metadata.py` (`test_patch_vrm_metadata.py`), and direct suites `test_audit_shaders.py`, `test_audit_privacy.py`, `test_validate_props.py`, `test_lint_layers.py`, `test_architecture_map.py` — all exercised in the full 521-test discovery run above.

## Limitations

- Pure Python and documentation slice; no `cargo test`, `cargo clippy`, Vulkan GPU run, Blender run, or human playtest was executed.
- External `glTF-Validator` and `sculta` executables are not installed in this environment; CLI integration stays covered by offline mocks plus real `shutil.which` CWD-shadowing tests on temporary `.cmd` executables.
