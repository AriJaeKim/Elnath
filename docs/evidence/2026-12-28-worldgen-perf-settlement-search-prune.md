# Settlement search pruning

- Date: 2026-12-28 JST
- Tested commit: `7405b5f11adf7fa55d31ca3c518611d4adbb5613`
- Base: `origin/main` at `afea0127688a46535333d012590c750f0983562b`
- Host: Windows 11 Pro, AMD Ryzen 7 7800X3D, rustc 1.100.1, CPU only
- Cargo environment: `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, `RUSTC_WRAPPER` empty, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `RUST_TEST_THREADS=1`

## Commands

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_worldgen --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_worldgen --all-targets` | 94 | 0 | 6 opt-in profiles |
| `cargo test --release -p elnath_worldgen --lib settlement::tests::profile_settlement_search -- --ignored --nocapture` | 1 per build | 0 | Other tests filtered |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 898 crates and 60 assets | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), zero findings | 0 | 0 |
| `git diff --check` and `git diff --check HEAD^ HEAD` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | stale (exit 1) | Refresh deferred to rollup |

The 94 passes cover library (38), binary (2), biome constraints (12), horizon hashes (1), distant summaries (5), navigation (10), navigation bake (11), prefetch (5), regions (6) and zero drift (4). Of the six ignored profiles, only settlement search ran separately.

## Callers checked

Both `generate` (Legacy) and `generate_constrained` (Connected) use `Ground::new → grade → Site::find`. Grading, connectivity, placement, scatter and hash serialization are unchanged. The existing independent brute-force test checks 60 terrains × 3 lot sizes, including wet samples and row-major ties.

Before changing the search, I ran `cargo test --release -p elnath_worldgen --lib settlement::tests::both_grades_keep_region_terrain_and_settlement_hashes -- --nocapture` on the base with a test-only recorder. It hashed each mode separately over the 64 home regions from `zero_drift.rs`. Both produced the following BLAKE3 digests over ordered lists.

| Input to `elnath_core::digest` | Base and tested commit, both modes |
|---|---|
| Canonical region hashes | `7e68fd43d372fe128d9914c6d8ae8bd07918171316859222b4d532782d9da545` |
| Per-region height raster digests | `38bdc607767aecb15e6e651cc0fa0dc9c2652d3585aa8a5576f6a2ee79e936f7` |
| Per-region complete settlement digests | `e900f53713f854f36109a60cb5b30bf1c45123148f6cda76109805183c1399e9` |

The regression test compares both modes directly for each seed, including every height and the complete settlement, then checks the three pins. Separate dry-ridge tests cover a case where the modes intentionally differ. All four unchanged `zero_drift.rs` tests passed. File SHA-256 before and after was `c651b542f151750a46f93577bef77b4e4d154a118acfef0ecb9d4a5c4c0004e8`.

## Performance

The old loop always performed `2 × width × (65 × centres + centres × 65)` scalar min/max operations per attempt. The new loop reads only rows 6 through 58 and widens only centre columns. Seeding extrema from the first sample in each direction bounds work at `2 × (width − 1) × centres × (53 + centres)`. A dry ramp forces that full cost. If all first-row lanes are wet or cannot improve the relief bound, the vertical window is skipped. Zero relief ends the search immediately.

| Lots per side | Before per attempt | After on ramp | Worst-case reduction | Before over 64 | After over 64 | Reduction |
|---:|---:|---:|---:|---:|---:|---:|
| 4 | 185,380 | 114,576 | 38.19% | 11,864,320 | 6,495,368 | 45.25% |
| 3 | 163,540 | 106,560 | 34.84% | 10,466,560 | 6,246,784 | 40.32% |
| 2 | 122,980 | 82,560 | 32.87% | 7,870,720 | 5,033,580 | 36.05% |
| All three | 471,900 | 303,696 | 35.64% | 30,201,600 | 17,775,732 | 41.14% |

The test counts both zipped loop lengths at every actual `widen` call. These are scalar source operations. They exclude branch predicates and do not predict machine instruction counts. The sweep forces each size on each ungraded height raster. Normal generation stops at the first successful size and sometimes starts at three.

### Release timing

The same `profile_settlement_search` test ran on the base with only the test harness added and on the tested commit. It precomputes 64 ungraded rasters, warms 10 sweeps per size and times 101 batches of 16 sweeps (1,024 searches each). Each cell gives p10 / median / p90 in nanoseconds per search from the batch means. The repeat ran the two release test binaries back to back with `settlement::tests::profile_settlement_search --ignored --nocapture --exact` (one pass each). Other work shared the host, so elapsed times vary.

| Lots per side | Base | Tested commit | Base repeat | Tested repeat |
|---:|---:|---:|---:|---:|
| 4 | 26,862 / 42,426 / 46,250 | 25,117 / 26,151 / 31,175 | 35,684 / 44,220 / 46,807 | 27,090 / 30,532 / 33,242 |
| 3 | 21,866 / 36,499 / 37,802 | 19,349 / 26,641 / 28,603 | 30,686 / 35,472 / 38,723 | 21,743 / 25,721 / 29,361 |
| 2 | 14,447 / 23,442 / 28,385 | 18,379 / 20,862 / 22,323 | 21,699 / 26,158 / 28,235 | 17,687 / 20,756 / 22,215 |

## Limitations

This is a CPU search measurement. Terrain generation, grading and navigation are outside the timed loop. No GPU run, human playtest or end-to-end frame timing was performed. No dependency, schema, journal or simulation change. Index refresh and independent blind review are deferred to the rollup.
