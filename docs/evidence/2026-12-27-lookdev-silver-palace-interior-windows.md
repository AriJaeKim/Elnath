# Shared-room Victorian window interiors

- Date: 2026-12-27 JST
- Tested commit: 6a6f636da7c925dc1ec3437492cf7504c754e690
- Base: `origin/main` at `a3c699892059f8d1a618b045c48b0a0029797896`
- Host: Windows, Intel Core i7-11370H, unoptimized dev and test profiles

## Commands

Cargo used `CARGO_BUILD_JOBS=1`, an empty `RUSTC_WRAPPER`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_INCREMENTAL=0`, `RUST_TEST_THREADS=1` and `RUST_TEST_NOCAPTURE=1`. Each Cargo invocation waited for RAM at or below 85% and CPU at or below 90%. The monitor checked for RAM over 90% during each command. At admission, RAM ranged from 50.5% to 59.5% and CPU from 9% to 90%.

| Command | Passed | Failed | Skipped |
|---|---:|---:|---:|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client room` | 13 | 0 | 0 ignored |
| `cargo test -p elnath_client facade` | 14 | 0 | 0 ignored |
| `cargo test -p elnath_client scenery` | 17 | 0 | 0 ignored |
| `cargo test -p elnath_client atmosphere` | 29 | 0 | 0 ignored |
| `python -I -B tools/audit_shaders.py --strict` | pass (exit 0), 12 shaders | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 898 crates and 60 assets | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | 0 | 0 |
| `git diff --check` | pass (exit 0) | 0 | 0 |
| `git diff --check HEAD~ HEAD` | pass (exit 0) | 0 | 0 |

Test filters overlap. Counts include all matching test binaries. Tests excluded by name are outside each filter.

```text
PASS crates/elnath_client/src/room.wesl (loc=83, bindings=1, textureSample*=0, @if=3 [MESHLET_MESH_MATERIAL_PASS, VERTEX_OUTPUT_INSTANCE_INDEX, VERTEX_UVS_B])
SUMMARY status=pass shaders=12 loc=3050 bindings=24 textureSample*=17 guards=22 errors=0 warnings=0
```

## Callers checked

- `Facade::build` compared both LODs to the original `batch` over the same solids for seeds 0 through 63. The fixture covered 233 low cottages, 70 tall cottages and 150 forges. It checked finish order, all positions, matching UV1 lengths and strict pane bounds. Gablets, porch lamps and door fanlights had zero spans.
- `scenery::spawn` ran headlessly with and without the shared handle. Each mapped glass entity had the shared extended material, one footprint tag, no standard material and `NotShadowCaster`. Far glass and the paper-only path retained ordinary paper. The fixture compared entity and triangle counts.
- `atmosphere::spawn` and `illuminate` exercised one pooled window asset, capped paper emission at dusk, night and midday, and unchanged asset ticks at steady state.
- The CPU mirror compared 24 ray exits on two storeys to independent f64 plane intersections. Maximum Euclidean error was **0.256812 µm** against a 50 µm limit. Tests also checked common wall hits from front and side, continuity across a mullion, room shading, Fresnel endpoints, tag bounds and the 20–28 m fade ahead of the 30 m LOD switch.

## Performance and coding practices

| Aggregate over both LODs of 453 houses | Original batching | With room spans |
|---|---:|---:|
| Nonempty finish batches | 5,283 | 5,283 |
| Triangles | 4,620,096 | 4,620,096 |
| Glass UV1 pairs | 0 | 460,956 |

The cottage used 6 near and 5 far batches. The forge used 7 near and 6 far batches. The additional pairs occupy 3,687,648 bytes across the full fixture. The near glass stream is built on region creation. All houses share a single 16-byte material extension with no new texture or geometry pass. Lighting writes use the paper refresh condition. The change uses Bevy's forward PBR path, adds no dependency or external asset and does not write simulation or journal state.

## Limitations

GPU captures, actual draw-call counts, GPU timing, index refresh (including architecture map generation and verification) and independent blind review are deferred to rollup. No hidden GPU run, human playtest, full client suite or replay check was performed. The geometry measurements do not establish GPU cost.

An additional temporary offline WESL and Naga probe validated forward variants with and without UV1 using Bevy 0.20.1 shader sources. A diagnostic variant omitting the instance index failed inside Bevy's own standard PBR input helper, which reads that field unconditionally for ordinary meshes. Bevy's mesh pipeline always enables the instance index. Room-specific reads require both attributes and exclude the meshlet pass.
