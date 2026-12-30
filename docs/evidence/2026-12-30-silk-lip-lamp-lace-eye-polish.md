# Silk lip paint, lamp hue, lace and satin filtering, lid-aware catchlights

- Date: 2026-12-30 JST
- Tested commit: e957f333ed5146cc95e7b0c82477dc5247d23644
- Base: main at 464021418f831b127c6b37e7364b5d750c11eb53
- Host: Windows 11, debug build with `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_TEST_DEBUG=0`; no GPU run

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client -- silk:: --test-threads=2` | 95 | 0 | 1,333 filtered out: 1,315 unit, 11 `motion_qa`, 3 `qa_suite` and 4 `render_qa` tests |
| `python -I -B tools/audit_shaders.py --strict` | pass (15 shaders, 0 errors, 0 warnings) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (0 findings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (60 assets, 898 crates, 0 errors) | 0 | 0 |
| `git diff --check origin/main` | pass (exit 0) | 0 | 0 |

An earlier run of the test command failed to compile with invalid build artifacts while the disk had about 4 GB free. After `cargo clean` of this worktree and with the settings above, it passed, both before commit 1 and on commit 1.

## Callers checked

- `portrait` (Aster's face): the lip test applies a CPU mirror of the erase mask to the shipped `assets/textures/face.png`.
- `paint_expression`: run in ECS for left, right and combined eye meshes, including missing channels and a removed weights component.
- `lamp_specular`, lace coverage, `float_fade` and `lid_catch`: CPU mirrors plus shader text assertions. The `silk::` shader assertions and the shader audit cover the callers in `silk.wesl`.

## Limitations

- No GPU run, capture or human playtest. The shader was not compiled by a GPU pipeline, and the look of all five changes is unreviewed.
- The CPU mirrors restate the shader math. They do not execute WGSL.
- `paint_expression` now clamps every expression weight to 0..1, including the face's vowels.
- An eye mesh that spans both eyes still has one uniform, so it shows the average of the two blinks.
- Satin filtering changes only the float wave and its roughness hand-over. The anisotropic lobe itself is unchanged.
- The `Silk` uniform stays at 192 bytes.
