# Masonry contact shadows and gaslamp culling

- Date: 2026-12-27 JST
- Tested commit: `b5caff0be2569372081ee4839d13ababfae66bd2`
- Base: `origin/main` at `381e1538fe937ecc36a7c8afc6c1146b7e7f8814`
- Host: Windows, Intel Core i7-11370H, unoptimized dev and test profiles

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | — | — |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | — | — |
| `cargo test -p elnath_client -- masonry gleam` | 19 (18 masonry, 1 gleam) | 0 | 0 ignored, 986 unit and 18 integration tests filtered out |
| `python -I -B tools/audit_shaders.py` | 11 shaders (exit 0) | 0 errors, 0 warnings | — |
| `python -I -B tools/audit_shaders.py --strict` | 11 shaders (exit 0) | 0 errors, 0 warnings | — |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 findings | — |
| `git diff --check` and `git diff --check 381e1538..HEAD` | both exit 0 | — | — |
| `python -I -B tools/audit_provenance.py` | 898 crates, 60 assets (exit 0) | 0 errors | — |
| `python -I -B tools/generate_architecture_map.py --check` | — | stale map (exit 1) | Index refresh deferred to rollup |

Both shader audits reported the same summary.

```text
SUMMARY status=pass shaders=11 loc=2979 bindings=23 textureSample*=17 guards=19 errors=0 warnings=0
```

Cargo ran sequentially with `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`. Preflight samples stayed below the 85% RAM and 90% CPU limits. A preliminary dependency build stopped when the session was interrupted. During test compilation CPU reached 100% with concurrent host work. After reducing this build to one logical CPU at idle priority, sustained high load returned. The first test build was stopped before any tests ran. The same command restarted from cache at below-normal priority on two logical CPUs after three in-budget readings (last sample 44.06% RAM and 79% CPU). Further CPU spikes prompted another reduction to one idle-priority CPU. Two logical CPUs at below-normal priority resumed after three readings below 50%.

## Callers checked

- `masonry::register` assembles the stone shader. The layout test checks Bevy's generated 592-byte uniform, binding 100, ordered WESL fields and offsets 0, 32, 36, 40, 44, 48, 64, 80 and 336 bytes.
- `scenery::sky` supplies the plaza sun. The fragment keeps the ORM sample and normal derivatives outside divergent branches. The contact path uses Bevy's explicit depth reads. No lamp or sky term takes the sun's contact factor.
- `atmosphere::illuminate` supplies clustered lamps. Masonry keeps wall visibility and Bevy's finite-radius point-light correction separate from the wrapped pool cutoff. The water path in `paint::register` uses the same range guard through `lamplight`. Volumetric cones use a separate shader and were unchanged.
- A temporary CPU harness assembled both shader sources with the local Bevy 0.20.1 modules. WESL compilation and Naga validation passed all four combinations of masonry or forward with contact shadows, depth prepass and SSAO enabled together or disabled together. The validator used all validation flags and cube-array texture support.

## Boundary continuity and performance

For a single shadow-mapped sun, the direct term contains `max(dot(n, sun), 0)`. At or below zero, the contact factor cannot change the pixel. A zero sun, a zero shadow factor or a non-receiver also needs no trace. Positive grazing angles keep the original raymarch. Multiple suns retain the shared factor. Dry surfaces still receive direct sunlight, and Bevy returns full visibility beyond its last cascade. Neither wetness nor camera distance alone proves a zero contact contribution. Dry, non-pooling or steep fragments skip two noise evaluations and ripple setup because their puddle weight is exactly zero.

For squared distance `d²` and range `R`, tint and gleam carry `max(0, 1 - d²/R²)²`. Value and first derivative vanish at the radius. At `slope = -0.22/0.78` the wrapped pool meets zero continuously, and the highlight is already zero for all nonpositive slopes. The shader compares the original weight directly, preserving the faint positive wrap. Tests compare culled and unculled results at the boundaries and neighboring f32 values, including the 9.5 m street lamp.

A temporary CPU count over the test inputs gave the following branch counts. These counts describe synthetic inputs, with no estimate of GPU frame time.

| Work | Base | Tested |
|---|---:|---:|
| Contact traces across 90 single-sun cases | 90 | 12 |
| Wall visibility calls across 112 lamp cases | 64 | 32 |
| Tint and attenuation evaluations in those unobstructed cases | 64 | 25 |

## Limitations

RTX 2080 Ti GPU frame timing, the four shared index updates and independent review of the final head remain for rollup. No hidden GPU run, image comparison or human playtest. No new dependencies, runtime allocations, draw calls, simulation state or save changes.
