# Harden traveler VRM safety metadata and asset/fixture generators

- Date: 2027-01-02 JST
- Tested commit: `d8e6b1d656144b9484aa70e5d2e2e4dc570f3012`
- Base: `origin/main` at `93d343cf7ca688b5589688c7940b09106eb310f8`
- Host: Windows 11 x86_64, Python 3.14.7 (pure Python stdlib, regenerated traveler VRM JSON metadata, and docs; no Cargo build/test, Vulkan GPU capture, or Blender run)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B tools/patch_vrm_metadata.py --check assets/avatars/traveler.vrm --require-mit` | pass (exit 0; 0 errors) | 0 | 0 |
| `python -I -B tools/patch_vrm_metadata.py --check assets/avatars/traveler-layered.vrm --require-mit` | pass (exit 0; 0 errors) | 0 | 0 |
| `python -I -B tools/patch_vrm_metadata.py --check assets/avatars/yura.vrm --require-mit` | pass (exit 0; 0 errors) | 0 | 0 |
| `python -I -B tools/validate_props.py --warnings-as-errors assets/avatars/traveler.vrm assets/avatars/traveler-layered.vrm` | pass (exit 0; 0 errors, 0 warnings) | 0 | 1 (optional Khronos `glTF-Validator` binary not installed) |
| `python -I -B tools/optimize_meshes.py --check assets/avatars/traveler.vrm assets/avatars/traveler-layered.vrm assets/avatars/yura.vrm` | pass (exit 0; 0 faults) | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_traveler_weights.py" -v` | 13 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_lipsync_cues.py" -v` | 15 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_victorian_pbr_textures.py" -v` | 50 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_validate_props.py" -v` | 38 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_patch_vrm_metadata.py" -v` | 9 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_optimize_meshes.py" -v` | 36 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_provenance_audit.py" -v` | 24 | 0 | 0 |
| `python -I -B tools/generate_victorian_pbr_textures.py --check` | pass (exit 0; 15 sheets checked, 0 problems) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 899 crates, 62 assets, 39 SPDX) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0; current) | 0 | 0 |
| `git diff --check 93d343cf7ca688b5589688c7940b09106eb310f8..d8e6b1d656144b9484aa70e5d2e2e4dc570f3012` | pass (exit 0) | 0 | 0 |

## Summary of verified changes

- **Explicit VRM 1.0 MIT/SFW safety flags on shipped traveler rigs (`tools/generate_traveler.py`, `assets/avatars/traveler.vrm`, `assets/avatars/traveler-layered.vrm`, `assets/PROVENANCE.json`, `assets/avatars/README.md`):**
  - Added all four explicit `False` VRM 1.0 safety flags (`allowExcessivelyViolentUsage`, `allowExcessivelySexualUsage`, `allowPoliticalOrReligiousUsage`, `allowAntisocialOrHateUsage`) to `extensions.VRMC_vrm.meta` in `tools/generate_traveler.py`, matching `tools/patch_vrm_metadata.py::MIT_SFW_META`.
  - Regenerated `assets/avatars/traveler.vrm` (`695a877c3271ad5b484b8b87bb6755a8e72fe4f18b1cd8abd41c26e718f5d3f1`) and `assets/avatars/traveler-layered.vrm` (`28cac25e6476004c9d2778b0a97754f1206ca22a8823a998f2321a6fdda192d0`); `assets/avatars/traveler.vrma` (`bc9691792df2e71f5259c39d9bab76460a5b332bc13126f137bf0ae81e4c54af`), skeleton (`SKELETON_SHA256`), and geometry/textures (`OTHER_GEOMETRY_SHA256`) are byte-for-byte unchanged.
  - All three shipped avatars (`traveler.vrm`, `traveler-layered.vrm`, `yura.vrm`) now pass `tools/patch_vrm_metadata.py --check --require-mit` with 0 errors and `tools/validate_props.py --warnings-as-errors` on both traveler rigs with 0 warnings.
- **Import safety for `tools/generate_traveler.py` and `tools/generate_hud.py`:**
  - Removed module-import-time `OUT.mkdir(...)` and top-level file generation in both generators, guarding execution behind `def main(out=OUT): ...` and `if __name__ == "__main__": main()`. Deferred Pillow imports inside `generate_hud.plate()` so importing `generate_hud.py` works in pure stdlib environments and never writes to `assets/` whether Pillow is installed or absent.
- **Container and accessor hardening in `tools/test_traveler_weights.py`:**
  - Replaced raw header offset slicing in `Rig.__init__` with `validate_props.split_glb` (requiring a valid `BIN` chunk), used `view.get("byteOffset", 0)` and `accessor.get("byteOffset", 0)` with exact `count * item_bytes` bounds checking per glTF 2.0, and dispatched primitive index unpacking by `accessor["componentType"]` across `5121` (`UNSIGNED_BYTE`), `5123` (`UNSIGNED_SHORT`), and `5125` (`UNSIGNED_INT`).
- **Shared CWD-safe binary resolution and duplicate-key rejection in `tools/generate_lipsync_cues.py` (`tools/test_lipsync_cues.py`):**
  - Replaced the hand-rolled `resolve_binary()` implementation with `tools/_win_which.resolve_non_cwd_binary` (preserving `.bat`/`.cmd` shim refusal and audio/output alias refusal) and added `object_pairs_hook=unique_object` to `validate()` so duplicate JSON keys are rejected at every nesting level.
- **Scoped `--check` and atomic PNG writes in `tools/generate_victorian_pbr_textures.py` (`tools/test_victorian_pbr_textures.py`):**
  - Scoped `stale()` when explicit positional `materials` arguments are passed to `--check` (`check_orphans=not args.materials`) so checking a subset of materials against a mixed directory checks only the requested sheets, while preserving full orphan detection on default `--check` / `--check --all`.
  - Replaced direct `Path.write_bytes` output with `write_png_atomic()` using a same-directory temporary file, symlink refusal, `os.replace`, and guaranteed temporary-file cleanup on error.

## Mandatory per-slice gates

- **Domain Tool Alignment:** Pure Python standard library across offline generators, auditors, and unit tests (`generate_hud.py` retains Pillow only when `plate()` executes); reuses `tools/validate_props.py::split_glb`, `tools/patch_vrm_metadata.py::validate_vrm_metadata`, and `tools/_win_which.py::resolve_non_cwd_binary` with zero new dependencies.
- **Performance Pass:** Runtime 60 Hz simulation CPU and 1080p GPU frame budgets are N/A for the offline Python scripts; regenerated `traveler.vrm` and `traveler-layered.vrm` add only 148 bytes of JSON metadata per file (`3,249,464 -> 3,249,612 B` and `3,264,620 -> 3,264,768 B`) with 0 vertex/triangle/bone/material/texture changes (`75,776` triangles, `42,978` vertices, `53` skin joints, `ACMR 1.036`, `ATVR 1.827`) and zero simulation or replay impact.
- **Good Coding Practices Pass:** Eliminates duplicated Windows `PATH` resolution and raw GLB header slicing, guards module imports from filesystem side effects, writes generated Victorian PBR PNGs atomically via temp file + `os.replace`, rejects duplicate JSON keys in lip-sync sidecars, updates `docs/FEATURE_CATALOG.md` and `docs/SYSTEMS.md`, and passes `generate_architecture_map.py --check`, `audit_privacy.py`, `audit_provenance.py`, and `git diff --check`.

## Callers checked

- `.github/workflows/ci.yml` (`python-tools` and `rust-fmt-and-provenance` offline gates): runs `test_traveler_weights.py` (13 passed), `test_lipsync_cues.py` (15 passed), `test_victorian_pbr_textures.py` (50 passed), `test_validate_props.py` (38 passed), `test_patch_vrm_metadata.py` (9 passed), `test_optimize_meshes.py` (36 passed), `test_provenance_audit.py` (24 passed), `audit_privacy.py`, `audit_provenance.py`, and `generate_architecture_map.py --check`.
- `crates/elnath_client` shipped avatar asset contract (`assets/avatars/traveler.vrm`, `assets/avatars/traveler-layered.vrm`): verified identical BIN chunk geometry, skin weights, skeleton, and embedded PNG maps via `test_traveler_weights.py`, `validate_props.py --warnings-as-errors`, `optimize_meshes.py --check`, and `patch_vrm_metadata.py --check --require-mit`.

## Limitations

- Pure Python stdlib + VRM metadata regeneration slice: no `cargo build`, `cargo test`, `cargo clippy`, hidden Vulkan GPU capture, or human playtest was run.
- `tools/test_textures.py` and executing `tools/generate_hud.py::main()` require external Pillow (`PIL`), which is not installed in isolated `python -I` stdlib on this host (`GeneratorImportSafety` exercises `generate_hud.py` import safety both with `PIL` absent and with a mocked `PIL` module, and `generate_traveler.py::main()` was verified end-to-end against `assets/textures/*.png`).
- Optional external Khronos `glTF-Validator` and external `rhubarb` binaries are not installed on this host (`validate_props.py` ran all built-in VRM/glTF checks with `--warnings-as-errors`, and `test_lipsync_cues.py` exercised CLI execution via subprocess mocks and temporary PATH executables).
