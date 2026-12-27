# Headless simulation, world generation, networking and tools

- Date: 2026-12-27–28 JST
- Tested commit: `88624f64753701554a22ed29de78784f95d25cca`
- Base: `main` at `f5a696f6e2537770e0a302d1ed28c47be7b6c7d3`
- Host: Windows x86-64, Ryzen 7 7800X3D, development and test profiles with debug information disabled

## Source branches

Each link opens the corresponding slice report. All nine remote tips matched the requested commits. The rollup tool merged them in this order and regenerated the architecture map. The first combined Clippy run found incompatible region helper arguments after the automatic merge. The shared helper now takes terrain and grading explicitly. Horizon workers select legacy grading. The map was regenerated after this correction and all checks below used the corrected commit.

| Source and evidence | Verified tip |
|---|---|
| [`origin/feat/sim-p1-atlas-save-restore-integrity`](2026-12-27-sim-p1-atlas-save-restore-integrity.md) | `4633cb7d49ddd198bdf5f8bd6c9e16547b4c1276` |
| [`origin/feat/worldgen-p1-settlement-apron-grading`](2026-12-27-worldgen-p1-settlement-apron-grading.md) | `9bff93dc2ca21a6ebe2c3282cd5b63ef5e56b4d3` |
| [`origin/feat/sim-polymath51-gen-stamped-astar`](2026-12-27-sim-polymath51-gen-stamped-astar.md) | `4454ca6f251330501d5b72d2b9c5a699610c0338` |
| [`origin/feat/sim-perf-wildlife-spawn-cache`](2026-12-27-sim-perf-wildlife-spawn-cache.md) | `e8b7c0dd5b3a96752bdeddaa3d459ce8118f05b6` |
| [`origin/feat/worldgen-perf-single-hash-bundle`](2026-12-27-worldgen-perf-single-hash-bundle.md) | `3bdc7008565c51aa068d15d46e9d42d46c53a6d5` |
| [`origin/feat/net-polymath54-pchip-remote-movement`](2026-12-27-net-polymath54-pchip-remote-movement.md) | `e82049947ac02d19bcaddfd1c2233b1b56c84a20` |
| [`origin/feat/net-p1-digest-tick-and-drain-freeze`](2026-12-27-net-p1-digest-tick-and-drain-freeze.md) | `0725d955771cf2485af1776d150c94f2b6409223` |
| [`origin/feat/tools-perf-arch-map-index-and-fixtures`](2026-12-27-tools-perf-arch-map-index-and-fixtures.md) | `fc33bd378f747a688f973f63d95fd82ed3cff732` |
| [`origin/feat/core-cli-perf-wave-h0-rules-hash-and-playtest`](2026-12-27-core-cli-perf-wave-h0.md) | `c237a8ae0879c5889e7fec49e06b1812b2eb1710` |

## Commands

`CARGO_BUILD_JOBS=1`, empty `RUSTC_WRAPPER`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `RUST_TEST_THREADS=1`. The final run used an eight-logical-CPU affinity mask and `RAYON_NUM_THREADS=2`. The integration step ran `python -I -B tools/generate_architecture_map.py` before committing. The following checks ran on the tested commit.

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | — | — |
| `cargo clippy -p elnath_core -p elnath_worldgen -p elnath_sim -p elnath_net --all-targets -- -D warnings` | pass (exit 0) | — | — |
| `cargo test -p elnath_core -p elnath_worldgen -p elnath_sim -p elnath_net --all-targets` | 999 | 0 | 37 marked `#[ignore]` |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | — | — |
| `python -I -B -m unittest discover -s tools -p "test_*.py"` | 435 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | — | — |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | — | — |
| `python -I -B tools/audit_shaders.py --strict` | pass (exit 0) | — | — |
| `git diff --check` | pass (exit 0) | — | — |
| `git diff --check f5a696f6e2537770e0a302d1ed28c47be7b6c7d3..HEAD` | pass (exit 0) | — | — |
| `python -I -B tools/audit_save_compat.py` | pass (exit 0) | — | — |

Provenance covered 898 crates and 60 assets. Privacy reported zero findings. All 11 shaders passed with no errors or warnings. The compatibility audit reported Atlas schema 1, checkpoint schema 5 and Protocol 13. The Rust totals cover 79 target summaries with no filtered tests. Raw output SHA-256 for the Rust suite was `79a069ce4f2da86404fb959b6f1ea68467bfdc93c3f1fe81752eab9da7473e71` and for Python was `70be960d0591388fd03d405d21591d0aaa2fe972adb98a512aaa2933aa5cce5e`.

## Callers checked

- `Atlas::restore` rejected empty banks and books and accepted omitted or sparse memories after a tick. Drain tests exercised `Atlas::step_with_refund_policy` at midnight, across replay and checkpoint restore, and on entry to a dormant region.
- Resident routes matched fresh searches across 64 seeds. The occupied-region fixture retained all original Atlas and wildlife pins at 4, 5, 20 and 64 regions. Warm ticks and both query paths satisfied `(warm, queries) == (0, 0)`.
- Worldgen covered opt-in dry border access, legacy hash pins and 24 byte-identical neighbors via `Prefetcher::for_horizon`. The desktop still calls `Prefetcher::new`.
- Server tests covered exact digest samples, empty intermediate stamps, off-cadence refresh and Protocol 13. Remote pose tests covered ramped movement, loss, bounds and fallback. The 50% p95 reduction in the slice report applies only to smooth ramps.
- Registry and inspection tests covered built-in digest reuse, independent playtest executions and CLI report bytes. The architecture map suite checked indexed resolution and shared fixtures.

## Limitations

The Rust harness left opt-in profiles, long stress runs and environment-dependent tests ignored. Two Rust attempts stopped at the CPU guard. A base refresh after PR #152 superseded a third partial run. The completed run used a 20% host CPU cap. Python 3.14 discovery reported one import error in 432 results because isolated Python lacked Pillow. The complete Python run used Python 3.12.14 with Pillow 13.0.0. All partial results are excluded. Slice timings and operation counts are documented in the linked reports. No new release benchmarks ran. No desktop build, client tests, cross-frontend save exercise, GPU run, live WAN session or human playtest ran. Shader checks were static. Client integration and visual validation remain deferred.
