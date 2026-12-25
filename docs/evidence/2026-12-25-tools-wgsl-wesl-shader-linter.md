# WGSL/WESL shader static linter

- Date: 2026-12-25 JST
- Tested commit: 370354ff00c30a0aa9224f4a2f63b607642fe243
- Base: origin/main at 94645d3910886a651b5c870d6837d8bcd8920b35
- Host: Microsoft Windows 11 Pro, AMD Ryzen 7 7800X3D 8-Core Processor, Python 3.14.7. No GPU and no Rust build.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B tools/audit_shaders.py --json` | pass, exit 0 (9 shaders, 0 errors, 0 warnings) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | pass, exit 0 (9 shaders, 0 errors, 0 warnings) | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_audit_shaders.py" -v` | 24 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass, exit 0 | 0 | 0 |

## Shader summary

| Shader | LOC | `@binding` | `textureSample*` | `@if` feature guards | Status |
|---|---|---|---|---|---|
| `crates/elnath_client/src/forward.wesl` | 127 | 3 | 2 | 5 (`CONTACT_SHADOWS`, `DEPTH_PREPASS`, `SCREEN_SPACE_AMBIENT_OCCLUSION`, `VERTEX_COLORS`, `VERTEX_UVS_A`) | pass |
| `crates/elnath_client/src/gleam.wgsl` | 80 | 0 | 0 | 2 (`CONTACT_SHADOWS`, `DEPTH_PREPASS`) | pass |
| `crates/elnath_client/src/impostor.wesl` | 137 | 4 | 5 | 0 | pass |
| `crates/elnath_client/src/lantern.wgsl` | 17 | 0 | 0 | 0 | pass |
| `crates/elnath_client/src/mask.wesl` | 38 | 2 | 1 | 5 (`MAY_DISCARD`, `NORMAL_PREPASS`, `PREPASS_FRAGMENT`, `UNCLIPPED_DEPTH_ORTHO_EMULATION`, `VERTEX_UVS_A`) | pass |
| `crates/elnath_client/src/masonry.wesl` | 102 | 1 | 0 | 2 (`CONTACT_SHADOWS`, `DEPTH_PREPASS`) | pass |
| `crates/elnath_client/src/mist.wgsl` | 9 | 0 | 0 | 0 | pass |
| `crates/elnath_client/src/silk.wesl` | 1070 | 9 | 9 | 13 (`MORPH_TARGETS`, `NORMAL_PREPASS`, `NORMAL_PREPASS_OR_DEFERRED_PREPASS`, `PREPASS_FRAGMENT`, `PREPASS_PIPELINE`, `REGIONAL`, `REGIONAL_QA`, `SKINNED`, `SOFT_TISSUE`, `UNCLIPPED_DEPTH_ORTHO_EMULATION`, `VERTEX_COLORS`, `VERTEX_NORMALS`, `VERTEX_UVS_A`) | pass |
| `crates/elnath_client/src/world.wgsl` | 136 | 0 | 0 | 0 | pass |
| **Total** | **1716** | **19** | **17** | **17 unique** | **pass** |

## Callers checked

None in the game runtime. `tools/audit_shaders.py` is a standalone developer CLI; `tools/test_audit_shaders.py` is discovered automatically by `tools/test_*.py` unittest runs in CI.

## Limitations

- Pure Python stdlib static analysis only. Does not compile WGSL/WESL through `naga`, `wesl`, or a Vulkan/DX12 driver.
- `discard-uniformity` checks intra-function control flow (`discard;` followed by implicit-derivative calls in the same function scope) and does not trace inter-procedural helper calls that contain `discard;`.
- `prepass-import-guard` infers prepass pipeline participation statically from shader markers (`PREPASS_PIPELINE`, `PREPASS_FRAGMENT`, `bevy_pbr::prepass`) rather than parsing Rust `Material` trait registrations; completely unguarded SSAO/contact-shadow imports are always errors regardless of pipeline.
- `smoothstep-constant-order` evaluates constant scalar/vector expressions (with WGSL truncating integer division vs float division) and lexically scoped module/function/block `const` definitions while respecting parameter/`let`/`var`/inner-`const` shadowing; runtime expressions with non-identical edges are not evaluated.
- Verified on Windows only. No Rust build, no hidden GPU run, and no human playtest apply to this tooling slice.
