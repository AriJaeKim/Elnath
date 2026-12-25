# Clean-room Yura anime Face SDF and Iris HDMF parallax map generator

- Date: 2026-12-25 JST
- Tested commit: `1cd30ef2cca2153e9a4cca9c6276c373ecc3202a`
- Base: `origin/main` at `94645d3910886a651b5c870d6837d8bcd8920b35`
- Host: Windows 11, AMD Ryzen 7 7800X3D, Python 3.14.7 (stdlib only). No GPU and no Rust build.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_generate_yura_face_maps.py" -v` | 9 | 0 | 0 |
| `python -I -B tools/generate_yura_face_maps.py --out-dir <temp> --size 256` | pass, exit 0 (`0.636 s`) | 0 | 0 |
| `python -I -B tools/generate_yura_face_maps.py --out-dir <temp> --size 256 --check` | pass, exit 0 (`2 maps checked (256x256), 0 problems`) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 (`884 crates, 42 assets, 0 errors`) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass, exit 0 | 0 | 0 |

## Shader Encoding & Output Digests (`256×256`)

| Output File | Format | Bytes | SHA-256 | Shader Consumer |
|---|---:|---:|---|---|
| `yura_face_sdf.png` | RGBA8 (`sRGB` chunk) | 31,182 | `837018f3fdedd3d871e6dae429ee46c99fb22b0c1fa1f8f2d2a90d340b10ab86` | `silk.wesl::face_light()` (`custom != 0u`, `R` = left-light yaw SDF, `G` = exact mirrored right-light yaw SDF, `B` = symmetric cheek blush, `A` = symmetric soft portrait/brow-chin mask) |
| `yura_iris_hdmf.png` | RGB8 (linear, no `sRGB`) | 37,068 | `f3a170ede3447be3a121b41b425231c0bd345cd066073c3fb68a36bbed9976ca` | `silk.rs::linear_hdmf()`, `silk.wesl::recessed_uv()`, `iris_light`, `cornea` (`R` = recessed stroma sheen/caustic lobe, `G` = HDMF recessed depth with rim anchored at `255`, `B` = unshifted corneal highlight accent) |

## Callers checked

None in the shipped game binary yet. This slice adds the standalone offline generator `tools/generate_yura_face_maps.py` and its pure-stdlib test suite `tools/test_generate_yura_face_maps.py` without modifying `assets/` or Rust sources. CI discovers `tools/test_generate_yura_face_maps.py` through its `tools/test_*.py` test loop, and `test_shader_contract_matches_silk_wesl` verifies the expected channel equations remain present in `crates/elnath_client/src/silk.wesl`.

## Limitations

- Pure Python stdlib CPU tests only; no Rust build, no hidden Vulkan GPU capture, and no human playtest ran in this slice.
- Generated PNGs are not yet baked into `assets/avatars/yura.vrm` or `assets/textures/` (`assets/` was intentionally untouched in this slice); visual alignment on Yura's face and iris meshes under Dawn/Midday/Dusk/Night lighting must be checked in a subsequent VRM export and hidden Vulkan capture.
- Tests ran on Windows 11 with Python 3.14.7 only; zlib compression bytes across different system zlib builds (`zlib` vs `zlib-ng`) are unverified (pixel payloads are deterministic).
- `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, and `docs/BACKLOG.md` were not modified in this parallel slice to avoid rollup merge conflicts.
