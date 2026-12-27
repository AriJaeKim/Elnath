# Connected cobble puddles and amber lamp streaks

Tested on 2026-12-28 JST at `53fa21f6b2638ac0ea4ed3feb4caa2b86f7d32ca`, based on `f5a696f6e2537770e0a302d1ed28c47be7b6c7d3`.

## Puddle connectivity

The CPU mirror uses the shipped cobble ORM red channel (sheet SHA-256 `12ec3a2965c9e39a426fdb3d14479955968f5635d217cc491102661eb47fa6a5`) with bilinear repeat sampling and a transverse row of the tessellated crowned road. Each Rain window covers 2.68 × 8 m at 1 cm spacing, with wetness 0.7 and a fixed texture phase. The eight world offsets in `rain_connects_cobble_pools_across_road_windows` yield 1,715,200 samples. The test compares the previous mask retained at 16 m with the connected fill at 7 m. It counts four-neighbor regions above 0.5 without wrapping across window edges.

| Measurement | Previous | Connected |
|---|---:|---:|
| Regions across eight windows | 4,110 | 1,462 |
| Mean regions per window | 513.75 | 182.75 |
| Wet samples | 1,218,461 | 1,191,951 |
| Wet coverage | 71.04% | 69.49% |
| Sum of largest regions / total wet samples | 91.54% | 99.01% |

Every window had fewer regions. The total fell 64.43%. This is a local height threshold, with no flow simulation or volume conservation. The common basin, joint and crown terms fade to the old mask from 7 to 16 m. Stone keeps the old mask throughout. Tests cover 41 wetness steps, both blend boundaries and their adjacent floats, flat tangents and zero pooling on walls.

## Lamp profile

A fully pooled horizontal surface uses perceptual roughness 0.055, squared roughness floored at 0.012 and F0 of 0.02. The 4,300 lm lamp is 2.66 m high with a 9.5 m range. The eye is 3 m horizontally from the post and 1.5 m high. Two 5,001-point profiles at 0.1 mm spacing cross the mirror point. Widths measure linear red gleam at half maximum before the final lamp gain. The renderer adds this gleam after the world grade.

| Measurement | Circular | Stretched |
|---|---:|---:|
| Longitudinal width | 117.3 mm | 188.5 mm |
| Transverse width | 77.1 mm | 77.1 mm |
| Peak linear red | 1.33999 | 0.83782 |

Length increased 60.70% and peak red decreased 37.48%. All 10,002 samples retained the same diffuse pool. The dry control matched the unstretched lamp exactly. The wrapped cutoff, range, occluded streets and recesses have separate regression tests.

The GGX distribution ratio stays between 0.625 and 4.096 for stretch up to 1.6. A 128 × 128 midpoint integration in slope space at five alpha values and three stretch factors measured projected integrals from 1.0000251 to 1.0000397. This checks the normal distribution only. Smith visibility, Schlick Fresnel, wall visibility, blocked PBR subtraction and the single aggregate hue-preserving shoulder remain in place.

## Wiring and checks

`masonry::register` and `paint::register` both assemble the shared lamp code. The masonry path computes the projected view direction once per eligible fragment and reuses the half-vector inside `lamp_eval`. The forward water caller passes `NO_STREAK`. No extra light loop, uniform bytes, bindings or texture samples. The generated uniform still measures 592 bytes at binding 100 with all nine field offsets unchanged.

The existing runtime wet guard skips the new fill, both wet noise bands and ring work when dry. The stretch defaults to one, so dry lamps skip the ratio. The transformed ORM sample and normal derivatives remain outside these branches. This is a source-level arithmetic check. No claim about compiler flattening or GPU instruction count.

| Command | Result |
|---|---|
| `cargo fmt --all -- --check` | Exit 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | Exit 0 |
| `cargo test -p elnath_client masonry` | 22 passed, 0 failed, 0 ignored, 0 measured. Filtered out 1,045 unit tests and 18 integration tests (11 motion, 3 suite, 4 render) |
| `python -I -B tools/audit_shaders.py --strict` | 11 passed, 0 errors, 0 warnings |
| `python -I -B tools/audit_provenance.py` | 898 crates, 60 assets, 0 errors |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `git diff --check` and `git diff --check HEAD^ HEAD` | Exit 0 on the code commit |

```text
SUMMARY status=pass shaders=11 loc=3039 bindings=23 textureSample*=17 guards=19 errors=0 warnings=0
```

A temporary CPU harness also compiled the assembled masonry and forward sources against Bevy 0.20.1 using WESL and Naga with all validation flags. All 12 variants passed across two callers, three attribute sets (neither UV nor tangent, UV only, both) and contact shadows, depth prepass and SSAO toggled together.

Cargo used one build job, one test thread, dev and test debug level 0, and an empty compiler wrapper. `RUST_TEST_NOCAPTURE=1` exposed the measurements. An initial dependency warm-up stopped when Windows dropped the empty wrapper setting. Passing the empty string in the child environment disabled the wrapper. A test build then stopped before running tests when a dependency selected Rust 1.85.1. Pinning the process to the workspace Rust 1.100.1 compiler resolved it. The passing test build started at 71.82% RAM and 69% CPU and peaked at 86% RAM. Clippy started at 56.54% RAM and 35% CPU and peaked at 63% RAM.

## Deferred to rollup

GPU captures, GPU timing, motion through the 7–16 m transition, visual checks for flooding and lamp contrast, index refresh and independent blind review remain open. No hidden GPU run or human playtest. No gameplay, journal, replay or save changes.
