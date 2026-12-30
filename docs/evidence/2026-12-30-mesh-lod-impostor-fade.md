# Morph-aware mesh LOD, tree card normals and whole-surface fade

- Date: 2026-12-30 JST
- Tested commit: 6b7cc3324fdc0fd65d9c6aafde061723f3ee98e4
- Base: main at d87c567de73a1af4a580038ad31365e77c98c462
- Host: Windows 11, RTX 3050 Ti Laptop GPU, debug

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client mesh_lod:: -- --test-threads=2` | 24 | 0 | 2 ignored: hidden Vulkan crowd runs |
| `cargo test --locked -p elnath_client --bin elnath_client impostor:: -- --test-threads=2` | 9 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client fade:: -- --test-threads=2` | 5 | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | 15 shaders, 0 errors, 0 warnings | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | 0 errors | 0 | 0 |
| `git diff --check origin/main HEAD` | pass, exit 0 | 0 | 0 |
| `cargo run --locked -p elnath_client -- --smoke target/smoke-lod` | pass, exit 0, no warning or error lines | 0 | 0 |

## Morph check, before and after

Run before the rebase, on the same sources over `f31544ede84639d7cc737737aadcf90433847c76`, with the new check switched off and then on.

| Measure | Check off | Check on |
|---|---|---|
| `tiers_add_no_triangle_that_a_morph_target_turns_over` | failed, 4 turned-over triangles in a tier | passed, 0 |
| Aster triangles, near / medium / far | 74816 / 26435 / 13188 | 74816 / 26435 / 13188 |
| Yura triangles, near / medium / far | 867696 / 217560 / 72281 | 867696 / 217562 / 72293 |
| `mesh_lod::` run time, one sample each | 22.77 s | 23.07 s |

## Callers checked

- `Shape::fits` is called by `simplify` through `build_tiers`, which `work` runs for `MeshLodPlugin`. The unit tests build both bundled avatars and the synthetic meshes.
- `impostor.wesl` is registered by `impostor::register`. Its change is checked by shader text, a CPU mirror of the blend curve and the static audit. It keeps four texture reads and the same uniform and bindings.
- `faded` is appended to the prepass, pane, forward, mask, masonry, room and impostor shaders. It returns false at level 0, as the comparison it skips did. `fade::` tests cover its CPU mirror and the shader text.

## Limitations

- The morph check holds one target at full weight. Partial weights and combinations of targets are not checked. The new test counts triangles that turn over against their own base shape on one synthetic sheet, not on the bundled avatars.
- Build overhead is bounded by one pass over the targets for each moved triangle. The two run times are single debug samples of the whole test filter, not a benchmark.
- The smoke run used a hidden window. It did not show which tree cards were on screen. No capture under camera rotation, GPU timing or human playtest was done, so reduced silhouette flicker is not observed.
- The ignored Vulkan crowd tests were not run.

- **Rebase note:** Rebased onto `235cab613699aa9b68bd5a067a2d27862bae598c` (disjoint from `mesh_lod.rs`, `impostor.{rs,wesl}`, and `fade.{rs,wgsl}`); rebased code commit `dfd0a56e8a4665c8f567500ed64238d962089b5e` is byte-identical in those files to tested commit `6b7cc3324fdc0fd65d9c6aafde061723f3ee98e4` (Rust tests not rerun after rebase).
- **Rebase onto PR #190:** Rebased onto `f7461e52f89b274c8141be647783b704d85338a5` (disjoint from `mesh_lod.rs`, `impostor.{rs,wesl}`, and `fade.{rs,wgsl}`); rebased code commit `ea235ee9727f8cf5eadb2188343514b7f88955b7` is byte-identical in those files to tested commit `6b7cc3324fdc0fd65d9c6aafde061723f3ee98e4`.
