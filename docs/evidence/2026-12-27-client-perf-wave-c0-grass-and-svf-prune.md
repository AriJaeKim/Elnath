# Client efficiency C0 — grass clearance and sky visibility

- Date: 2026-12-27 to 2026-12-28 JST
- Tested commit: `92bee99523b72dbe7aaf3b4778666f26844012e5`
- Base: `origin/main` at `a3c699892059f8d1a618b045c48b0a0029797896`
- Host: Windows 11 Home, Intel Core i7-11370H, unoptimized test and dev profiles

## Commands

Cargo ran with `CARGO_BUILD_JOBS=1`, `RUSTC_WRAPPER` empty, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `RUST_TEST_THREADS=1` and `RUST_TEST_NOCAPTURE=1`. Before each Cargo command, RAM was at most 60.2% and CPU at most 56.2%. The build monitor had a 90% RAM stop limit.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | — | — |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | — | — |
| `cargo test -p elnath_client grass` | 4 | 0 | 0 ignored, 1,045 filtered out |
| `cargo test -p elnath_client svf` | 14 | 0 | 0 ignored, 1,035 filtered out |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | — | — |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | — | — |
| `git diff --check` | pass (exit 0) | — | — |
| `git diff --check a3c699892059f8d1a618b045c48b0a0029797896 HEAD` | pass (exit 0) | — | — |

Counts include all test binaries. The two filters share the grass and SVF crossing test. A preliminary dependency build before the tested commit stopped in `nalgebra` with `STATUS_IN_PAGE_ERROR` when disk space ran out. It resumed after space became available.

## Callers checked

### Grass

On a cache miss, `garden::GrassAssets::plant` rasterizes the road, plaza, wall and step bounds into a temporary 256 × 256 boolean mask. The 0.5 m density sampler reads one cell per call. The mask adds 64 KiB of scratch for the 128 m field and drops after image creation. Cached fields skip this work.

`grass_mask_matches_brute_force_at_every_town_texel` exercised seed 42 at (0, 0) with 16 buildings. The old short-circuit scan made 445,040 paving and 966,822 building comparisons. Rasterization made 7,704 footprint comparisons including treads. This removes **1,404,158 of 1,411,862 comparisons (99.454%)** per cold build. The combined count includes roads and the plaza. Buildings alone cannot account for 1.30 million comparisons on this grid.

All 65,536 density values matched the brute-force reference with step clearance by `f32::to_bits`. Only 120 texels changed from the original mask, all cleared for doorsteps. The placement seed, ground sampler and grass style are unchanged.

`grass_bilinear_samples_are_clear_across_cottage_and_forge_doorsteps` covered seeds 0 through 63 at (0, 0). Cottages and forges use the same three stone treads in `facade::door`. The test checks every texel that can contribute to a bilinear density sample anywhere on the 1.55 m wide steps through 0.89 m past the front wall. **0 of 453 doorsteps** had any positive contributing density after clearance, including **0 of 303 cottages** and **0 of 150 forges**. Before clearance all 453 had a positive contributing texel. This conservative CPU measure does not reproduce the reported 286 intersections.

### Sky visibility

`svf_pruning_preserves_every_baked_byte_and_skips_distant_walls` counted actual calls to `BuildingBox::ray_entry_m` for the same town. The original ray-major search made 4,037,632 calls. The per-texel distance check and ray bounds reduced that to 123,264, saving **3,914,368 calls (96.947%)**. The reference, counted implementation and production `SvfGiMap::bake` matched byte for byte across all 65,536 RGBA8 bytes, including bent normals, wall dilation and shelter. A separate test covers inclusive 32 m endpoints.

The atmosphere tests exercised `PlazaSvfGi` shelter and matching grass and sky map reuse after a crossing. Both optimizations stay in client presentation and add no per-frame allocations, dependencies, simulation changes or journal writes.

## Limitations

These are CPU operation counts. GPU timings, rendered blade positions and wind-driven contact were not measured. No hidden GPU run or human playtest was performed. The GPU visual check, index refresh and architecture map verification, and independent blind review are deferred to rollup. The full workspace test suite and replay checks were outside this focused run.
