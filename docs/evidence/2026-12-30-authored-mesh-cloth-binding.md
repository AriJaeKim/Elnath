# Opt-in authored-mesh cloth binding

- Date: 2026-12-31 JST
- Tested commit: d86f567e708fc171ea3948001f8d54a61c5c1071
- Base: main at 9d109542d35b7c623bd219100b8b88a558d74828
- Host: Windows 11, CPU only. Cargo with `CARGO_BUILD_JOBS=2` and `CARGO_INCREMENTAL=0`.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client secondary:: -- --test-threads=2` (debug) | 248 | 0 | 3 benchmarks marked ignored |
| `cargo test --release -p elnath_client --bin elnath_client authored_step_cost -- --ignored --nocapture --test-threads=2` | 1 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (0 findings) | 0 | 0 |

`elnath_client` has no library target, so the tests run with `--bin elnath_client`. There is no `tools/check_privacy.py`; `tools/audit_privacy.py` is the privacy check.

Seven tests are new: `authored_cloth_is_optional_and_a_bad_entry_never_breaks_the_sidecar`, `authored_topology_welds_seams_and_builds_edges_bends_and_tethers`, `authored_topology_rejects_what_cannot_be_simulated`, `authored_cloth_steps_stay_finite_and_tethered_without_allocating`, `authored_cloth_draws_the_avatar_mesh_and_hands_it_back`, `authored_pins_hold_their_bone_and_free_skirt_nodes_never_drape_backward` and `authored_hull_normals_stay_welded_across_a_hard_edge`. The eighth, `authored_step_cost_at_the_node_cap`, is the ignored benchmark.

The pin test was also run against two deliberately broken builds. It failed without the drape clamp and failed with rigid pins turned off.

## Solver cost at the cap

Release build, one CPU, a synthetic tube-shaped garment, 240 steps with a kicked pose. Three runs:

| Nodes | Faces | Step | Display | Worst step and display together |
|---|---|---|---|---|
| 1,200 (cap) | 2,320 | 2.22 to 2.33 ms | 0.96 to 1.01 ms | 4.51 to 4.82 ms |
| 4,000 (rejected cap, one run) | 7,840 | 9.30 ms | 3.94 ms | 21.31 ms |

The solver steps at 120 Hz, so a 60 fps frame runs about two steps: roughly 5.5 ms at the cap and 22.5 ms at 4,000 nodes. The cap was lowered to 1,200 for that reason. The generated panels' `cloth_cost` benchmark, from the same release build, measured 1.56 ms a step in motion and 2.98 ms in the arm run.

The 1,200-node runs were made before a last one-line bounds guard in the strain limiter, which was not benchmarked again. The debug tests, clippy and the other checks ran on the tested commit's code.

## Callers checked

- `bind::regional` (from `render::attach`): a sidecar written without `authored_cloth`, and with an empty list, asks for nothing. The existing sidecar tests pass unchanged.
- `render::install_binding`: exercised through a sidecar with a valid and a rejected entry on synthetic primitives.
- `render::detach`: the primitive and its ink hull get their loaded mesh and `SkinnedMesh` back, and no entity is spawned or despawned. If another system replaced the mesh, the replacement stays and skinning and culling are still restored.
- `render::animate`: compiled and linted. Its authored branch calls `present_authored`, which the test calls directly, not through the system.
- `Cloth::install` (`cloth: true`) and the solver's existing tests: covered by the `secondary::` run.

## Performance and coding practices

Stepping and display preparation of authored cloth allocate nothing once warm (`crate::heap::allocs`). One avatar is capped at 1,200 welded nodes, and each primitive at 20,000 source vertices and 14,400 indices, checked before the index buffer is collected. Mesh upload time and whole-frame time were not measured. `clippy -D warnings` passes and no dependency was added.

## Limitations

- No GPU run, no human playtest and no real avatar. No bundled manifest uses `authored_cloth`, and the exporter does not write it.
- 1,200 nodes is a coarse budget: a dense garment mesh is rejected and stays skinned.
- A bound garment draws a private unskinned copy of its mesh, because the loaded mesh is shared and a skinned one would be posed twice. That copy is not picked up by mesh LOD.
- Pinned vertices follow one anchor bone rigidly, not their skin weights, so a limb can show through a pinned band.
- The generic body capsules may push a slim garment outwards.
- Authored garments have no self-collision or layer ordering and keep their rest tangents.
- While the solve is unhealthy, the garment keeps its last uploaded shape, or the bind pose before the first upload.
- Without the limb rig the garment stays skinned.
