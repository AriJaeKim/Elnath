# Gilded window leaf, sign badge and badge readability (A31, N32, F32)

- Date: 2026-12-28 JST
- Tested commit: 57061580a3c5da71b1a21fc346a633bc21400ca4
- Base: `main` at a7e646a05db14d494c5d527f3cd365b2b4588ff3
- Host: Windows 11 Pro, debug, one build job and one test thread
- Result: all checks below pass. **The two-entity N32 banner was rejected and reverted.**

This replaces the evidence for 1326f3ee61f390d068bf00d64d56574884e07b79, which failed review and one `live.rs` test.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client room:: -- --test-threads=1` | 10 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client street:: -- --test-threads=1` | 10 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client look:: -- --test-threads=1` | 9 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client stream_furnishes_the_streets_within_the_entity_budget -- --test-threads=1` | 1 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=1` | 1,173 | 0 | 9 ignored: 6 timing profiles or benchmarks, 2 need Vulkan and the bundled VRM, 1 needs an audio output |
| `python -I -B tools/audit_shaders.py --strict` | 12 shaders, exit 0 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | 0 | 0 |
| `git diff --check a7e646a05db14d494c5d527f3cd365b2b4588ff3..HEAD` | pass, exit 0 | 0 | 0 |

## N32: two-entity banner rejected

The Pass 11 gate rejects an iron badge entity if it displaces a working prop. It did, in 9-lot and 16-lot towns, so it is gone.

- `PropKind::entities` and `dress` match the base commit again. No lamp or planter is displaced in any town. The 16-lot town is back to 7 lamps, 3 banners and 4 planter pairs, 99 + 21 = 120 entities.
- The entity budget test in `live.rs` passes, including the shadow assertion at line 3924. `live.rs` is unchanged.
- The badge keeps its raised rim, sunk field and boss as geometry in the cloth's plaster batch, which costs no entity. It replaces a flat box, so each banner has more triangles.
- The badge does not have the iron finish. A one-batch material mask is left for a later shader slice.

## A31: one study pane

- The leaf shows only in the right-hand ground-floor window of the cottage at (72, 9.297, 52) m, on the plaza of the first world (seed 42, region 0, 0). `leaf_mask` compares the house position the shader already has. It adds no draw or texture read and leaves the footprint tag alone.
- `one_house_in_the_first_world_has_the_leaf`: 1 of 16 houses there, none in 87 other regions (63 other seeds and the 24 regions around the first).
- `the_leaf_stays_dark_metal_under_the_real_clear_night_palette` uses `scenery::palette` and `scenery::hour`. The leaf's luminance is 0.0343. The lit room behind it is at least 10.7 times brighter over 15 sight lines, and the leaf stays below the reflected sky.

## F32: geometric readability

- Each strip is the shortest screen distance between two projected edges: the badge edge and the foot of the rim, or the rim and the boss. Every ring uses its own depth.
- `strips_match_the_nearest_of_many_points_on_the_projected_edges` agrees with brute-force sampling within 0.00015 px on 144 strips. The middle of an edge overstated the narrowest part by up to 0.049 px.
- 14 of 36 views fall below 2 px. None reads mirrored.
- The report calls it `shop_badge_geometric_readability`. It reads no pixels.

## Callers checked

- `through_glass` is called by `fragment` in `room.wesl`, for each near pane.
- `dress` is called by `furnish` for the world stream, and by the budget test in `live.rs`.
- `read_badge` is called by `badge_geometry`, which `judge` adds to the look report.

## Limitations

- No GPU run, hidden or visible, and no person looked at it. The engine has not compiled `room.wesl` on this commit. The shader audit is static, and the leaf tests run Rust copies of the shader functions.
- Whether the badge reads after light, fog, grade and antialiasing is unknown until a GPU capture. The report passes no blockers, so only a unit test exercises occlusion. No row fails the look report.
- The study house is a fixed position. If world generation moves it, the leaf disappears and the test fails. Regions outside the 88 checked could hold a house at the same position.
- Frame time was not measured.
- `elnath_sim` and `elnath_net` tests were not run. Neither crate changed.
- The feature catalog, systems list and backlog are left for the rollup.
