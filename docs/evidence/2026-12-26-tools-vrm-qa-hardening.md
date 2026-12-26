# Offline VRM and mesh QA hardening

Implementation commit `7aebead0e7c845b34346c6472db9e74984e72d3d` on base `8a398853f44309799afb9c59da61819e1006fef1`.

## Verification

Python 3.12.14 with Pillow 13.0.0 ran all 25 tool test files.

| Check | Result |
| --- | --- |
| `python -I -B -m unittest discover -s tools -p "test_*.py" -v` | 410 run, 409 passed, 1 failure, 0 errors, 0 skipped |
| Same command with each individual test filename as the pattern, one process per file | 410 passed, 0 failures, 0 errors, 0 skipped |
| Changed suites included above | 20 mesh, 26 prop and 18 layer tests passed |
| `python -I -B tools/validate_props.py assets/avatars/traveler-layered.vrm assets/avatars/traveler.vrm assets/avatars/yura.vrm` | 3 accepted, 0 errors. Both Traveler files warn about default permissions. Yura has all nine masks. |
| `python -I -B tools/audit_privacy.py` | 0 findings across 525 tracked files at the implementation commit |
| `git diff --check` and `python -I -B tools/generate_architecture_map.py --check` | Passed |

Single-process discovery imports Pillow through `test_textures.py`. The existing `test_victorian_pbr_textures.py` test `test_no_pillow_dependency_is_loaded` asserts that Pillow is absent from the entire process. It passed alone and in the isolated 48-test file. Both texture files are unchanged.

## Coverage and limits

- The optimizer compares complete vertex and morph records and oriented triangle multiplicities. Reversing triangle order in a temporary copy of layered Traveler preserved all 74,816 faces across 26 index streams. Corrupting one face then failed comparison.
- Skin weights must sum to one across sets within 0.0001 per vertex. Joint indices must fit every skin bound to that mesh. The new value checks require dense embedded data. VRM declarations trigger validation even in GLB and glTF containers.
- Layer lint with `--strict` requires at least two distinct layers and every unordered pair. Use `--expected-pairs N` to detect missing directory members.
- Tests used stand-ins for gltfpack and Sculta. Khronos glTF-Validator was unavailable. No Cargo build or runtime playtest ran.
- The four documentation indexes remain unchanged. Their refresh is deferred to rollup.

## Review Fix Verification

Implementation commit `dfbdfcd56411071b8c17977134d06857282a6a96` addresses all five review findings. Python 3.12.14 with Pillow 13.0.0 ran each module in a separate process using `python -I -B -m unittest discover -s tools -p <filename>`. The focused counts are included in the full sweep.

| Check | Result |
| --- | --- |
| `test_optimize_meshes.py` | 26/26 passed |
| `test_validate_props.py` | 34/34 passed |
| `test_lint_layers.py` | 18/18 passed |
| All 25 `tools/test_*.py` modules, isolated | 424/424 passed, 0 failures, 0 errors, 0 skipped |
| `python -I -B tools/validate_props.py assets/avatars/traveler-layered.vrm assets/avatars/traveler.vrm assets/avatars/yura.vrm` | 3/3 accepted, 0 errors, 2 default-permission warnings on the Traveler files. Yura passed with 9/9 masks. |
| `python -I -B tools/audit_privacy.py` | 0 findings across 526 tracked files |
| `git diff --check` and `python -I -B tools/generate_architecture_map.py --check` | Passed |

The optimizer now compares local transforms, hierarchy, scenes, textures, samplers, image SHA-256 digests, mesh extras and animation channels with decoded sampler data. Overlapping `BLEND` faces must retain draw order. Opaque face reordering and cyclic rotations still pass.

The validator checks effective sparse and implicit-zero data, limits expanded accessor storage to 256 MiB per file and preserves warning-only handling of external and data-URI buffers in glTF. It requires set zero on each skin-bound primitive and checks nested VRM structures and references. Invalid weight formats no longer trigger a spurious pairing error.

The optimizer tests used a gltfpack stand-in. Khronos glTF-Validator was unavailable. No Cargo build or runtime playtest ran.

## Final Polish Verification

Implementation commit `53432e5d0d1e97de893dffdf24c67bc3711a2890` passed all 81 focused tests on Python 3.14.7.

| Check | Result |
| --- | --- |
| `test_optimize_meshes.py` | 29/29 passed |
| `test_validate_props.py` | 34/34 passed |
| `test_lint_layers.py` | 18/18 passed |
| Focused total | 81/81 passed, 0 failures, 0 errors, 0 skipped |
| `python -I -B tools/validate_props.py assets/avatars/traveler-layered.vrm assets/avatars/traveler.vrm assets/avatars/yura.vrm` | 3/3 accepted, 0 errors, 2 default-permission warnings on the Traveler files. Yura passed with 9/9 masks. |
| `python -I -B tools/audit_privacy.py` | 0 findings across 526 tracked files |
| `git diff --check` and `python -I -B tools/generate_architecture_map.py --check` | Passed |

Passing counts use `python -I -B -m unittest discover -s tools -p <filename> -v` once per file. The combined file-path invocation failed before running tests because isolated mode could not import `tools` (3 import errors). The validator without paths exited 2 because it requires input files. Khronos glTF-Validator was unavailable. The optimizer tests used a gltfpack stand-in.

The regression checks that 256 samplers across two animations decode each shared accessor once. A separate synthetic run with a 16 MiB output and 256 samplers retained 49,722 bytes in Python allocations traced during `animation_contract`, excluding the input. Other tests reject a changed `VRMC_node_constraint` weight with unchanged `extensionsUsed`, lost node extras or camera binding, and lost primitive extensions or target names.
