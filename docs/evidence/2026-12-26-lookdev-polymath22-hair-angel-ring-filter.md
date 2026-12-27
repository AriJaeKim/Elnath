# Angel-ring hair coverage · 2026-12-26

Code and tests at `e71aa9f9d56fc88f39e59a6629672033f8ea7701`, based on `3fc4fe9caf860a3084e08d0863effd6324f9ab01`.

## Scope

CPU and shader-audit verification only. The live RTX 2080 Ti `AvatarPan` frame-time and temporal-variance pass is deferred to the serialized hidden-GPU run. There was no human playtest.

`hair_ring` now averages the white-gold core over the signed `fwidth(t)` interval. It integrates both sides of the crest using the cubic smoothstep primitive, including its linear tail. A pixel enclosing the whole band receives the band area divided by the footprint. At or below 0.5% of the ramp span, the point sample avoids cancellation with a maximum approximation error of 0.00000625. Coincident edges use hard-band overlap. Non-finite inputs yield zero coverage.

The existing `Hybrid`, `Endfield` and `Zzz` styles keep their widths, wetness response, halo and secondary sheen. The Silk uniform remains 192 bytes.

## CPU measurements

- `cargo test --locked -j 2 -p elnath_client silk` passed 55 tests with 0 failures and 0 ignored. The three integration binaries had no matching tests.
- The four `silk::tests::angel_ring_` tests passed again with `--nocapture`. The f32 mirror differed from the f64 reference by at most **0.000018240** over **8,514 cases** (limit 0.0001). The reference evaluates the point at zero width and uses 512 midpoint samples over the nonzero support for overlapping boxes, normalized by the entire footprint.
- All six dry and wet profiles stayed in [0, 1], were symmetric and nonincreasing away from the crest within 0.000001, and preserved integrated area within 0.00001. Tiny footprints matched the point profile. The tests also cover zero span, non-finite inputs and the largest finite f32 footprint.
- Moving the crest across one pixel in 256 steps at a footprint of three times the outer radius reduced synthetic variance by **95.338% to 98.227%** versus point sampling (minimum required 30%). This measures the isolated core on CPU.

## Checks

The CPU guard interrupted early builds. One restart used a dependency's older Rust toolchain and failed with E0514. The successful test and Clippy runs used the workspace stable toolchain (Rust 1.100.1), two build jobs, no debug symbols and one test thread.

- `python -I -B tools/audit_shaders.py` and its `--strict` variant each passed 11 shaders with 0 errors and 0 warnings.
- A local Rust probe parsed the assembled Silk, mist and lantern source with the locked WESL parser. Naga parsed and validated both new WGSL helpers. This did not compile a live Bevy pipeline.
- `cargo clippy --locked -j 2 -p elnath_client --all-targets -- -D warnings` completed with 0 warnings. `cargo fmt --all -- --check` and `git diff --check` reported 0 differences and 0 whitespace errors respectively. `python -I -B tools/audit_privacy.py` reported 0 findings.
- `python -I -B tools/generate_architecture_map.py --check` reported a stale map after adding the tests. The map, catalog, systems list and backlog refresh are reserved for rollup #149.
