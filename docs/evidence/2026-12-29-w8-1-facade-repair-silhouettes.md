# Two shopfront sign repairs with different silhouettes (Pass 15 A42)

- Date: 2026-12-29 JST
- Tested commit: a90d82d3361d69775c5ae24b15ddc8a38302bd82
- Base: origin/main at 190cb3639929b3c0aedb5ea19fe2ec6526383adf
- Host: Windows 11 x86_64 workstation, debug profile, no GPU run

## Change

The near-only iron strip on each shopfront sign board is now split. Both bays carry the same central lozenge. The outer end of the left sign has a proud wire U around a field, and that of the right sign a broad closed web around a field set below its face.

The new parts keep the `shopfront trim` name, `TRIM` and `IRON` colours and the existing iron finish. They stay within the old strip's length and front depth and inside the board face. They are taller than the old 30 mm strip (lozenge 68 mm, repairs 66 mm) so the two ends can be told apart.

## Commands

Run with `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, `RUSTC_WRAPPER=`, `CARGO_PROFILE_DEV_DEBUG=0` and `RUST_TEST_THREADS=1`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | none |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | none |
| `cargo test --locked -p elnath_client --bins facade -- --test-threads=1` | 28 | 0 | 0 ignored, 1271 filtered out |
| `cargo test --locked -p elnath_client --bins street -- --test-threads=1` | 16 | 0 | 0 ignored, 1283 filtered out |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | none |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 | none |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | none |
| `python -I -B tools/generate_architecture_map.py --check` | fail (exit 1, map stale) | 1 | not regenerated, see Limitations |

New tests in `facade::tests`, counted in the 28:

- `facade_sign_repairs_leave_the_far_mesh_and_batches_alone`
- `facade_signs_share_a_closed_clear_lozenge`
- `facade_sign_ends_draw_a_wire_fork_and_a_cut_recess` (narrowest and widest window spacing)

## Far-mesh parity with the base

A temporary test, not committed, hashed the packed far vertex buffers of all 453 generated houses on both commits.

| | Base 190cb363 | Tested commit |
|---|---|---|
| Far vertices | 3,954,912 | 3,954,912 |
| Far batches | 2,415 | 2,415 |
| Far digest | `45c4c6516ed14d85` | `45c4c6516ed14d85` |
| Near vertices | 12,112,236 | 12,291,624 |

Far batches are unindexed on both. The near increase is 396 vertices (132 triangles) per house.

## Callers checked

- `shopfronts` is the only caller of `sign_ironwork`, and `sign_ironwork` is the only caller of `rect_ring`.
- `shopfront trim` is not in `DISTANT`, so none of it reaches the far mesh.

## Limitations

- No GPU capture and no human playtest. Readability at 2 m is inferred from the sizes (8 mm wire against 18 mm web, 7 mm against 12 mm relief), not seen.
- `docs/ARCHITECTURE_MAP.md` is stale for this change. The rollup owner regenerates it and updates the other shared indexes, as this slice may only edit `facade.rs` and this file.
