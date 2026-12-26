# Yura face and iris maps, teeth and winks

Verified on 2026-12-26 JST at `4a9004caf41fadcc3cfe6d5df6022e4364ecd960`, based on `be88d90c11d812576fbecb6cf4a1f5418fc76b0a`.

## What changed

The base included the generator but neither PNG. The two 256 × 256 outputs now ship under `assets/textures/yura/` with MIT provenance. The VRM is unchanged.

| File | Sampling | SHA-256 |
| --- | --- | --- |
| `yura_face_sdf.png` | sRGB color, linear alpha | `837018f3fdedd3d871e6dae429ee46c99fb22b0c1fa1f8f2d2a90d340b10ab86` |
| `yura_iris_hdmf.png` | Linear RGB | `f3a170ede3447be3a121b41b425231c0bd345cd066073c3fb68a36bbed9976ca` |

- `avatar::DressingRoom::dress` marks Yura with both `Shipped` and `CustomAvatar`. Only this combination can use the fallback in `silk::dress`. Embedded shading-shift maps keep priority. Local VRMs with identical names keep their original behavior.
- The face uses flags `3` for the distance field and blush/occlusion. Both irises use flags `1` and share one linear handle. Later spawns reuse both handles.
- The shader reads one face texel for RG and BA, and one hair texel for the ring and Endfield strand lobe. Sweep sample sites fell from eight to six. All four iris samples retain their own UVs.
- `silk::paint_expression` combines the bilateral blink with the matching side's wink. Meshes with no identifiable side retain the previous average. Dotted teeth paint uses `DETAIL` and receives no eyelid multiplier. Non-teeth ivory retains the sclera alias.

## CPU checks

The tests read mesh names, material names, alpha modes and MToon extensions from `assets/avatars/yura.vrm`. They feed eight corresponding primitives into Bevy ECS with and without the shipped marker. They check the actual Silk inputs and use a CPU copy of the lid and highlight equations. Left and right winks preserve the open eye's highlight at 1.0 and suppress the closed eye's highlight to 0.0. Teeth retain identical material inputs for both winks and a bilateral blink.

Cargo ran with `RUSTC_WRAPPER` empty, two jobs, incremental compilation off and dev/test debug info disabled.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Passed |
| `cargo clippy --locked -j 2 -p elnath_client --all-targets -- -D warnings` | Passed on retry after a CPU guard interrupted dependency checks |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- silk::` | 46 passed, 0 failed, 0 ignored, 836 filtered out |
| `python -I -B tools/audit_shaders.py --strict` | 11 shaders, 0 errors, 0 warnings |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `python -I -B tools/audit_provenance.py` | 898 crates, 60 assets, 0 errors |
| `python -I -B -m unittest discover -s tools -p test_generate_yura_face_maps.py` | 9 passed |
| `python -I -B tools/generate_yura_face_maps.py --out-dir assets/textures/yura --check` | 2 maps matched byte for byte |
| `git diff --check` and `git diff --check origin/main...HEAD` | Passed |

The additional `python -I -B tools/generate_architecture_map.py --check` reported stale Silk entries. The rollup owns the index refresh. No GPU capture, full VRM scene load or human playtest was performed.
