# Carried props craft, Pass 180

2027-01-01 JST. Implementation `0eaca1d7dc4cfb1f4af9157526f7051542cee220` on `487e2ae1a9f6ae05fe1f91ac5ce313342fcc1557`.

## Performance

The startup test reads the meshes attached to the two persistent roots. Both use the same paint handle. Counts below are per prop. A batch here is a mesh/material submission, measured before GPU sorting or shadow passes.

| Prop | Triangles before and after | Vertices | Batches | Local contact checks |
| --- | ---: | ---: | ---: | --- |
| Hammer | 60 | 180 | 1 | The square haft spans +/-13 mm in X and Y at the grip. The cap ends 83 mm behind the socket and the ferrule starts 122 mm ahead. |
| Reeds | 84 | 252 | 1 | The middle reed runs +/-201.5 mm along X with its underside 0.5 mm above the palm plane. Both straps sit at +/-95 mm and clear the plane to within 0.001 mm. |

The original five and seven cuboids each contributed 12 triangles per solid. The replacement quadrilateral extrusions keep that cost. The hammer's only polished steel face occupies six vertices. No new system, entity, material, texture, animation update or per-frame allocation path. The existing warmed allocation and two-root test covers pose, IK and attachment. No GPU timing or rendered draw count was collected.

## Coding practices and callers

- Reused `Kit::shape`, `facade::extrude`, `cuboid`, `Brush` and the existing plaster finish. No new dependencies or assets. The startup test checks paired directed edges, nonzero triangle and projected UV areas, finite unit normals aligned with winding and grip geometry. Each solid is closed independently. Intersecting fittings remain separate shells.
- Checked `locomotion::register` -> `carried_props::unpack` at startup and `locomotion::pose` -> `support`, then `attach` -> `placement` after propagation. Only the two mesh builders changed in production. `Held` contains Tool and Bundle. Tea owns its own cup and saucer. The handoff test covers tea priority.
- Existing tests cover owner confirmations, replay and identical solo saves with and without the props. No simulation, journal, save schema or networking changes. No full client suite, external rigs, rendered finger clearance, GPU capture or human playtest.

## Verification

Windows, two build jobs, incremental off, dev and test debug info off. Reused a sibling Cargo target cache. Early cold Clippy and test builds were stopped for host contention and cache reuse. The CPU guard also stopped two attempts at 99% host CPU (66.15% and 62.16% RAM). The completed test and Clippy runs started at 62.70% and 61.10% RAM respectively. Two initial chunk-iteration diagnostics in the new test were corrected before the final runs.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Exit 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | **Exit 101**. Two baseline diagnostics, `hud.rs:402` (`too_many_arguments`) and `sound.rs:1869` (`unnecessary_lazy_evaluations`). Both files match the base. No diagnostic in the changed files. |
| `cargo test -p elnath_client --bin elnath_client carried_props -- --test-threads=2` | Exit 0, 12 passed, 0 failed, 0 ignored, 0 measured, 1585 filtered out in 12.11 s |
| `python -I -B tools/generate_architecture_map.py` | Exit 0, one map generated |
| `python -I -B tools/generate_architecture_map.py --check` | Exit 0, map current |
| `python -I -B tools/audit_privacy.py` | Exit 0, zero findings |
