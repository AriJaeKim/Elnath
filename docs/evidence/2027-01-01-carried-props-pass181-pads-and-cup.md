# Pass 181 · Reed pads and cup handle

Implementation `ff0f0f02880af016a08d44c5780459e7d8ea2d67` (test/doc follow-up `09a22d22c282eedc000aed4556acdf3a85b99c2d`) on `e1b9855321d42b249a6efa5af9d8960df870b11b`.

## Geometry

Counts are per prop. Before counts follow the base builders. The tests inspect the new non-indexed triangle lists and batch counts.

| Prop | Triangles before → after | Vertices before → after | Plaster batches before → after |
| --- | ---: | ---: | ---: |
| Bound reeds | 84 → 108 | 252 → 324 | 1 → 1 |
| Hammer | 60 → 60 | 180 → 180 | 1 → 1 |
| Cup including tea and band | 356 → 356 | 1,068 → 1,068 | 1 → 1 |
| Handle alone (included in cup) | 36 → 36 | 108 → 108 | 0 → 0 additional |

`carried_props::unpack` builds five reeds, two ties and two pads. Each pad adds 12 triangles. The folds taper from 38 to 28 mm wide at x = ±95 mm. They sit on the 63.5 mm reed tops, reach 67 mm under the 68 mm keepers and leave the palm plane at y = 0 clear. `startup_keeps_one_closed_vertex_painted_mesh_per_grip` checks both ties, convex shell orientation, opposing directed edges, UV area, normals and shared material.

`tea::cup` supplies both `tea::unpack` and the table settings. The 192-triangle bowl, 64-triangle tea and 64-triangle band are unchanged. A tapered extrusion replaces the outer rectangular bar. The outer grip stays at x = −63 mm with 7 mm depth. There is no new per-frame work or change to `tea::serve`, hand targets or saucer placement. No frame timing claim is made.

## XY aperture

`tea::tests::carried_props_cup_packs_the_lower_handle_without_moving_the_grip` checks directed-edge pairing via `facade::tests::volume`, positive signed volume per shell and normals against CCW winding. It measures coordinates in mm rounded to the nearest micron. Use positive distance from the axis on the negative-X side and the outer porcelain profile, excluding decorative paint bands.

- The bottom bar top and top bar underside bound y = 21 to 40 mm. Linear interpolation gives bowl radii 31.1, 36 and 39 mm at y = 21, 28 and 40 mm.
- The bowl occupies `B = (31.1 + 36) × 7 / 2 + (36 + 39) × 12 / 2 = 684.85 mm²`.
- Before, the inside edge was 60 − 3 = 57 mm from the axis. Opening = `57 × 19 − B = 398.15 mm²`.
- After, the edge runs from 45.76 mm at y = 16 to 51.76 mm at y = 46. Its mean over the opening equals its value at y = 30.5, or 48.66 mm. Opening = `48.66 × 19 − B = 239.69 mm²`.
- Reduction = `100 × (1 − 239.69 / 398.15) = 39.799070702%` rounded to nine decimal places.

## Verification

Windows CPU tests on the rebased commit with `CARGO_BUILD_JOBS=4`, `CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_INCREMENTAL=0` (started at 34% CPU and 59.2% RAM). The two filters overlap and the tea substring also selects unrelated names. No full suite, GPU capture or human playtest.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Exit 0, no output |
| `cargo test -p elnath_client --bin elnath_client carried_props -- --test-threads=2` | `test result: ok. 13 passed; 0 failed; 0 ignored; 0 measured; 1593 filtered out; finished in 16.68s` (on `09a22d22`) |
| `cargo test -p elnath_client --bin elnath_client tea -- --test-threads=2` | `test result: ok. 57 passed; 0 failed; 0 ignored; 0 measured; 1549 filtered out; finished in 113.94s` (on `ff0f0f02`; only the `carried_props_cup` test changed in `09a22d22`) |
| `python -I -B tools/generate_architecture_map.py --check` | Exit 0, `docs/ARCHITECTURE_MAP.md is current` |
| `python -I -B tools/audit_privacy.py` | Exit 0, `privacy audit OK: 0 findings across tracked files.` |
| `git diff --check origin/main..HEAD` | Exit 0, no output |
