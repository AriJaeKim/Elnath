# Garden foliage and tree craft, twin plaza pool copings, window-box blooms and raised shutter panels

- Date: 2026-12-30 JST
- Tested commit: 335bf4ed3af5bbf8a04bfa8138150871fdc4fe8a
- Base: main at f4422a6f4d636769d6ab9da1f51069515729693b
- Host: Windows 11, x86_64 CPU only, debug test profile, no GPU run

## Commands

Round 2, after the first blind review. Run with `CARGO_BUILD_JOBS=2` and `CARGO_INCREMENTAL=0`.
`<test>` stands for `cargo test -p elnath_client --bin elnath_client`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `<test> garden:: -- --test-threads=2` | 15 | 0 | 0 ignored, 1438 filtered out |
| `<test> scenery:: -- --test-threads=2` | 19 | 0 | 0 ignored, 1434 filtered out |
| `<test> facade:: -- --test-threads=2` | 29 | 0 | 0 ignored, 1424 filtered out |
| `<test> horizon:: -- --test-threads=2` | 13 | 0 | 0 ignored, 1440 filtered out |
| `<test> impostor:: -- --test-threads=2` | 9 | 0 | 0 ignored, 1444 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (0 findings) | 0 | 0 |
| `git diff --check f4422a6f4d636769d6ab9da1f51069515729693b` | pass (exit 0) | 0 | 0 |

The full `elnath_client` suite and `audit_provenance.py` were not run in this round.

## Review fixes

- Meadow petals are wound to face up. The petal test checks a positive Y normal on all five.
- The flared foot ring sits 0.6 of the first trunk tier (0.31 mesh units in height) below its
  former place, with the same radii and no added triangles.
- The rim disc under feet is at the outer coping top, 6 mm above the pool plane.
- The floating-part comment is back above `no_facade_part_floats`.

## Root clearance on sloped terrain

`root_ring_stays_buried_on_sloped_terrain` poses the foot-ring vertices and edge midpoints at every
`tree_sites` entry and compares them with the terrain height under each point.

| Sample | Trees | Exposed points | Least depth |
|---|---|---|---|
| Committed test: seeds 0 to 31, four regions each | 12693 | 0 | 0.031 m |
| One-off local widening: seeds 0 to 255, four regions each | 100366 | 0 | 0.023 m |

A variant that also widened the sunk ring failed `impostor_atlas_is_deterministic_and_nonempty`
(larger bake bounds), so the ring keeps its radii. The visible flare is therefore a little smaller
than in the first round: about 0.35 instead of 0.40 mesh units at ridge radius where the trunk
meets level ground. No GPU capture compares the two.

## Triangle budgets

| Item | Triangles |
|---|---|
| Tree crowns, root flare, meadow petals, window-box blooms | 0 added |
| Plaza pool brass | 160 before, 800 after (one mesh, one draw) |
| Shutter panels, near mesh only | 96 added with four leaves, 144 with six |
| Cottage near house | 7408 to 11096 (6 batches), cap 12,000 |
| Cottage far house | 2280 to 3416 (5 batches) |
| Forge near house | 10844 to 11092 (7 batches), cap 12,000 |
| Forge far house | 3188 to 3632 (6 batches) |

Ranges cover 453 houses. Far-mesh vertex and batch parity (`BASE_FAR`) is unchanged.

## Performance pass

The new geometry is built once with its mesh and adds no per-frame system, entity or material.
The added cost is the brass triangle count and the near-house shutter panels above. Frame time was
not measured.

## Good coding practices pass

Changes stay in `garden.rs`, `scenery.rs`, `facade.rs` and the four index docs. New tests cover the
root flare, buried root ring on slopes, evergreen-only taper, petal gaps and facing, separated window-box blooms, the two stepped copings
and the near-only shutter panels. No dependency or asset was added, and no Silver Palace content
was used.

## Callers checked

- `garden::tree` is shared by the planted trees, the horizon trees and the impostor bake, so all
  three take the new tree mesh.
- `basin()` uses the new coping mesh. Pool water entity transforms are unchanged. Of the three paving
  discs, only the rim disc rose.
- The house builders call `shutters()`. The panel name is not in the far-mesh list.

## Limitations

No GPU run, hidden or visible, and no person played or visually reviewed the result. Appearance,
water-surface Z-fighting and frame time are argued from geometry and CPU tests only. The first
blind review's findings are fixed above; this head has not been re-reviewed.
