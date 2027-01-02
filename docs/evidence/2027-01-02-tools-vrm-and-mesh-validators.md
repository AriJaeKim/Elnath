# VRM, mesh, layer, and secondary-motion validator hardening

- Date: 2027-01-02 JST
- Tested commit: `09dfd91bb028845d425213196f2947e01037409c`
- Base: `origin/main` at `f24ef6efda4d0a5d35248211dffbb90ede511673`
- Host: Windows 11, CPU only, Python 3 (standard library only; no Cargo run)

## Commands

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `python -I -B -m unittest discover -s tools -p "test_validate_props.py"` | 42 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_optimize_meshes.py"` | 42 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_patch_vrm_metadata.py"` | 14 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_lint_layers.py"` | 23 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_secondary.py"` | 16 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_lint_architecture_detail.py"` | 12 | 0 | 0 |
| `python -I -B tools/validate_props.py assets/avatars/traveler-layered.vrm` | pass (exit 0, 0 errors, 1 pre-existing T-14 permission warning) | 0 | glTF-Validator not installed |
| `python -I -B tools/validate_props.py --require-soft-masks --warnings-as-errors assets/avatars/yura.vrm` | pass (exit 0, 0 errors, 0 warnings) | 0 | glTF-Validator not installed |
| `python -I -B tools/optimize_meshes.py --check assets/avatars/traveler.vrm assets/avatars/traveler-layered.vrm assets/avatars/yura.vrm` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/patch_vrm_metadata.py --check assets/avatars/yura.vrm --require-mit` | pass (exit 0, 0 errors) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0, map current) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, 0 findings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0, 62 assets, 899 crates) | 0 | 0 |
| `python -I -B tools/audit_save_compat.py --check-repo` | pass (exit 0, protocol 15) | 0 | 0 |
| `git diff --check f24ef6efda4d0a5d35248211dffbb90ede511673..HEAD` | pass (exit 0) | 0 | 0 |

## Callers checked

- `tools/lint_architecture_detail.py` (imports `validate_props` helpers `MAX_FILE_BYTES`, `FLOAT`, `UNIT_TOLERANCE`, `WIDTHS`, `is_number`, `is_count`, `parse_json`, `split_glb`, `Broken`, `show`): exercised via `test_lint_architecture_detail.py` (12 passed, 0 failed).
- `tools/optimize_meshes.py` (imports `_win_which.resolve_non_cwd_binary` and `validate_props` `split_glb`, `check_file`, `MAX_FILE_BYTES`, budget helpers): exercised via `test_optimize_meshes.py` (42 passed, 0 failed) and real-avatar `--check` on all three bundled `.vrm` files.
- `tools/patch_vrm_metadata.py` (imports `validate_props`): exercised via `test_patch_vrm_metadata.py` (14 passed, 0 failed) and `--check assets/avatars/yura.vrm --require-mit`.
- `tools/lint_layers.py` (imports `_win_which.resolve_non_cwd_binary` and `validate_props.MAX_FILE_BYTES`/`parse_json`): exercised via `test_lint_layers.py` (23 passed, 0 failed).
- `tools/export_secondary.py` (imports `validate_props.split_glb`/`MAX_FILE_BYTES`/`COMPONENTS`/`is_count`): exercised via `test_secondary.py` (16 passed, 0 failed); `index_sha256` canonical little-endian `u32` widening for `5121`/`5123` index buffers was cross-checked statically against `crates/elnath_client/src/secondary/bind.rs` (`reader.read_indices()?.into_u32()`).

## Limitations

- Pure Python tooling slice: no `cargo` builds or Rust tests were executed, no Vulkan GPU capture was run, and no human playtest was performed.
- External binaries (`glTF-Validator`, `gltfpack`, `sculta`) are not installed on this host; subprocess parsing, CWD-shadow blocking, and failure handling were exercised via offline mocks and temp fixtures only.
- Running `tools/validate_props.py --warnings-as-errors assets/avatars/traveler-layered.vrm` exits `1` due solely to the pre-existing 4 omitted VRM 1.0 permission keys in `assets/avatars/traveler-layered.vrm` (out of scope for this slice; `0` structural errors).
- Performance Pass: `N/A` for 60 Hz runtime simulation/GPU hot paths (offline Python CLI QA tools only; all new checks stream/validate within existing `MAX_FILE_BYTES` / `MAX_JSON_BYTES` caps).
