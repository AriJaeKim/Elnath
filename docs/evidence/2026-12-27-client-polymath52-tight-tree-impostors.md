# Polymath 5.2 — Tight polygon tree impostors

- Date: 2026-12-28 JST (stride fix and verification)
- Tested commit: `040c56ff6cee9bb72e1a2d52f9412f46f2cf3284`
- Base: `origin/main` at `a3c699892059f8d1a618b045c48b0a0029797896`
- Host: Windows 11, Intel Core i7-11370H, unoptimized dev and test profiles

## Commands

Cargo ran with `CARGO_BUILD_JOBS=1`, an empty `RUSTC_WRAPPER`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`. The build reused cached external dependencies. Tests also set `RUST_TEST_NOCAPTURE=1` for the measurements. The host load check held Clippy at 100% CPU and admitted it at 54% CPU and 57% RAM.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client horizon` | 13 | 0 | 0 ignored, 1033 filtered |
| `cargo test -p elnath_client impostor` | 8 | 0 | 0 ignored, 1038 filtered |
| `cargo test -p elnath_client foliage` | 1 | 0 | 0 ignored, 1045 filtered |
| `python -I -B tools/audit_shaders.py --strict` | 11 shaders (exit 0) | 0 errors, 0 warnings | 0 |
| `python -I -B tools/audit_provenance.py` | 60 assets and 898 crates (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), zero findings | 0 | 0 |
| `git diff --check` and `git diff --check HEAD^ HEAD` | pass (exit 0 each) | 0 | 0 |
| `git diff --exit-code a3c699892059f8d1a618b045c48b0a0029797896 HEAD -- crates/elnath_client/src/impostor.wesl` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | stale map (exit 1) | 0 |

Counts include all test binaries. The horizon and impostor filters both select the frustum test.

## Callers checked

- The horizon tile path calls `impostor::cards` once per tile with trees. Four stride-dependent operations in `horizon.rs` now use `impostor::CARD_VERTICES`. `horizon_trees_equal_planted_trees` steps through the cards and counts near-distance swaps. `drawn_tiles` reads both the swap distance and the planting height at the first vertex of each tree. Two tests call this helper, `same_frame_double_crossing_preserves_the_entire_ring` and `settled_cardinal_crossing_retains_overlap_and_only_summarizes_new_tiles`. The frustum test checks the explicit conservative bounds.
- `cards_carry_each_tree_once` checks the pivot, scale, yaw, species and near distance of every vertex in a mixed tile. `tight_cards_preserve_frame_uvs_and_face_the_eye` checks indexed fans, finite right/up coordinates, front-facing geometric normals and UV round trips for every baked direction. The shader expands coincident pivots, so the winding check uses expanded positions. The material still reads shading normals from the atlas.
- `impostor_atlas_is_deterministic_and_nonempty` compares two fresh CPU bakes and tests the encoded pigment against the mesh. For each of 64 views per species at 64, 32, 16 and 8 px, it checks every center with alpha at least 108/255 (cutoff 0.42) against all eight inward edge planes. At 64 px it also checks every nonzero texel's entire square by subtracting the projected half-width from each signed distance. The minimum allowed clearance is 1.5 base texels. This covers all 512 frame and mip combinations.

## Performance and coverage

| Species | Original area | Mesh area | Reduction | Covered centers across mips | Nonzero base squares | Minimum clearance (base px) | Clipped |
|---|---:|---:|---:|---:|---:|---:|---:|
| Deciduous | 1 | 0.6055908203125 | 39.4409% | 88512 | 69012 | 1.5 | 0 |
| Evergreen | 1 | 0.5869140625 | 41.3086% | 83434 | 65137 | 2.0 | 0 |

The test sums the six triangle areas in the original square's coordinate system and divides by four. Both species reduce candidate raster area by more than 39%, so any mix meets that threshold by this metric. Per tree, vertices increase from 4 to 8 and triangles from 2 to 6. One mesh per tile remains. The outlines are precomputed from the symmetric union of the view masks. Tile construction reserves the five output buffers once, with no per-frame fitting or new draw calls, bindings or texture data. The raw shader Git blob remains `d71e736661c8cb934f1659d2acfdcf90856a4ade`.

## Limitations

The stride fix changes only test assertions and has no runtime cost. These CPU checks measure normalized geometry and baked coverage. They do not measure GPU time, actual fragment invocations or continuously filtered, reprojected coverage between camera directions. No hidden GPU run or human playtest was performed. The architecture check reported stale line counts and source locations. Index refresh and map recheck remain for rollup, along with GPU timing and independent blind review. The full suite was not run. This presentation change leaves simulation, journal, saves and replay untouched.
