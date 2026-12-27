# Polymath 4.3 — Foliage mip coverage

- Date: 2026-12-27 JST
- Tested commit: `6c6b12c3a7e707daec5f140f9439531aafd68f62`
- Base: `origin/main` at `54fbdcf61431ab78553483f806964233d7c11c4b`
- Host: Windows 11, Intel Core i7-11370H, unoptimized Rust test profile with debug info disabled, two build jobs and one test thread

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client -- paint impostor` | 14 (exit 0) | 0 | 0 ignored, 995 filtered by name (977 unit, 11 motion, 3 suite, 4 render) |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), zero findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `git diff --check` and `git diff --check HEAD^ HEAD` | pass (exit 0 each) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | fail (exit 1), stale map | 0 |

The initial Clippy run flagged three constant-size chunk reads in the new leaf test. They were replaced with typed RGBA arrays before verifying the commit above. In that earlier iteration the provenance script ran a read-only `cargo metadata` query during Clippy. All Cargo commands for the tested commit ran sequentially.

## Callers checked

- `paint::register` selects `leaf_sheet` for `Paint::LEAVES`. The test baked the shipped leaf PNG twice and compared all ten levels with the ordinary `sheet` chain. Mip 0, straight RGB, transparent texels and byte count stayed unchanged.
- `Impostor::bake` uses `impostor::bake`. The CPU test baked both species from 64 directions twice and checked pigment, normal and volume equality, image dimensions, byte counts, borders and all 512 frame-level combinations. A separate test checked premultiplied RGB, normals and leaf values under attenuation, gain and saturation.
- Both paths measure the mip-0 fraction passing 0.42 (RGBA8 alpha at least 108). A stack histogram searches the available cutoffs for the closest fraction at each lower level. Ties favor the original cutoff. Each atlas frame has its own reference. Corrections affect only the output, so later filters still read the unscaled chain. This is an independent Rust implementation of the coverage idea in MIT DirectXTex `ScaleMipMapsAlphaForCoverage`. No imported code or new dependencies.

## Absolute coverage error

All values are percentage points relative to mip 0. Atlas means and maxima use the absolute error of each of the 128 frames. Before and after use the same base images. The maximum allowed error is 2 points at 32 and 16 pixels and 5 at 8 pixels.

| Atlas frame | Mean before | Mean after | Worst before | Worst after |
|---:|---:|---:|---:|---:|
| 64 | 0 | 0 | 0 | 0 |
| 32 | 0.20885467529296875 | 0.12569427490234375 | 0.537109375 | 0.4638671875 |
| 16 | 0.56514739990234375 | 0.16345977783203125 | 1.953125 | 0.68359375 |
| 8 | 1.25179290771484375 | 0.42972564697265625 | 4.0283203125 | 1.46484375 |

| Leaf side (px) | Before | After |
|---:|---:|---:|
| 512 | 0 | 0 |
| 256 | 0.4276275634765625 | 0.1201629638671875 |
| 128 | 0.7556915283203125 | 0.0171661376953125 |
| 64 | 1.5674591064453125 | 0.0293731689453125 |
| 32 | 1.9824981689453125 | 0.0682830810546875 |
| 16 | 3.4473419189453125 | 0.0682830810546875 |
| 8 | 0.0682830810546875 | 0.0682830810546875 |
| 4 | 23.3692169189453125 | 1.6307830810546875 |
| 2 | 48.3692169189453125 | 26.6307830810546875 |
| 1 | 48.3692169189453125 | 48.3692169189453125 |

The leaf base covers 51.6307830810546875%. At 2×2, three source alphas are 154 and the fourth is 155, so one shared scale can cover only 0%, 25% or 100%. The 1×1 level can only pass or fail. An independent sweep of distinct input alpha bytes found no closer attainable count on any measured level or frame.

## Performance

A temporary test harness timed the base and changed bake functions with Rust `Instant` before the code commit. Both binaries used the same profile and assets. Each sample timed PNG decode and leaf mip generation, then the complete two-species CPU atlas bake including rasterization and encoding. File writes and comparisons were outside the timers. After warm-up, 11 pairs ran in alternating order. Each row reports its own median, with the combined row using per-run sums.

| CPU bake | Before (ms) | After (ms) | Change |
|---|---:|---:|---:|
| Leaf sheet | 70.6915 | 71.7213 | +1.46% |
| Tree atlas | 1503.3945 | 1455.1903 | −3.21% |
| Combined | 1575.4100 | 1527.9642 | −3.01% |

The verified commit also logged a single leaf bake of 72.5700 ms and an atlas bake of 1540.1503 ms with `RUST_TEST_NOCAPTURE=1`. All medians met the 10% overhead target. Timing varies with the host, so the lower atlas median does not establish a speedup. The bake adds no shader instructions, draws, texture bytes or per-frame work. Simulation, journal, saves and replay paths are untouched.

## Limitations

GPU visual capture, human review and index refresh are deferred to rollup. The architecture map check detected changed source locations and helper/test counts. No indexes were edited. No hidden GPU run or human playtest was performed. CPU texel counts do not measure filtered coverage during camera motion. Independent blind review is pending before rollup.
