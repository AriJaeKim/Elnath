# Plaza raindrop rings and interior room trim

- Date: 2026-12-30 JST
- Tested commit: 0f1210455f6105d93c3f5cb5abf04b3ffa08a4be
- Base: main at d0c8898632ad6fed0bc8a63c5e3a8efcee1d6d82
- Host: Windows 11, debug, rustc 1.100.1, `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`

- Rebase: All four source and shader files are byte-identical to tested commit `0f121045` (`water::` 30/0, `room` 22/0).
- Only the index docs were merged on `503f65dc`, including a regenerated `ARCHITECTURE_MAP.md`.
## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass (exit 0) | 0 | none |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | none |
| `cargo test --locked -p elnath_client -- water:: --test-threads=2` | 30 | 0 | 0 ignored; 1386 filtered out |
| `cargo test --locked -p elnath_client -- room --test-threads=2` | 22 | 0 | 0 ignored; 1394 filtered out |
| `python -I -B tools/audit_shaders.py --strict` | pass (15 shaders, 0 errors, 0 warnings) | 0 | none |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | none |
| `python -I -B tools/audit_privacy.py` | pass (0 findings) | 0 | none |
| `python -I -B tools/audit_provenance.py` | pass (60 assets, 898 crates) | 0 | none |
| `git diff --check origin/main` | pass (exit 0) | 0 | none |

## Callers checked

- `water::register` → `water.wesl` `fragment` → `rain_ring_slope`, `tilted_normal`: a Rust mirror checks zero effect when dry, bounded finite slopes, scaling with rain, the distance fade and continuity at cell edges and the world wrap. Text checks tie constants and the call to the shader. `WaterOptics` stays 96 bytes with three bindings.
- `room.wesl` `through_glass` → `interior` → `trim`: a Rust mirror samples the room box at both edge softness limits and finds at most one zone above zero at each point. Text checks tie the constants and lines to the shader. No uniform or geometry changed.

An earlier version of the rings had a seam at the world wrap on the half-offset grid; the continuity test found it, and the cell index is now wrapped before hashing.

## Limitations

- No GPU run, hidden or visible: neither shader was compiled by the renderer, captured, timed or reviewed by a person. `audit_shaders.py` is a static check.
- The Rust mirrors use an infinitely small pixel for water and cannot reproduce GPU `sin` precision in the cell hash.
- Performance: not measured. By reading the code, dry water returns before the ring loop; wet water near the camera adds two hashed cells per pixel, and lit windows add a few `smoothstep` calls.
- Good coding practices: no heap allocation, dependency, texture or uniform added. Independent blind review is still pending.
