# BL-0506: occlusion culling in play, dithered detail switches and 16 m house blocks

> **Later change:** play no longer culls by default. `154c2a71` turned `OcclusionCulling` off in `detail::dress`, because it cost more than it saved. Render QA still uses it for the `culled` and `live` timings and the `fit` stills. The text below describes the tested commit. See the [Rollup 160 evidence](2026-12-29-rollup-160-silver-palace-rank8-bl0506-bl0508.md).

- Date: 2026-12-27 JST, rebased 2026-12-28 JST
- Tested commit: bca4212596de2de71071ca1711ad5b3d6e1e1bf7
- Base: `origin/main` at 1afa59330c9f2ec2c5abab0323685f0b4476adaf
- Host: `primary Windows 11 desktop`, Windows 11 26300, Ryzen 7 7800X3D, 31.1 GiB RAM, RTX 2080 Ti (driver 621.40), Vulkan, debug build

**On the earlier base, culling worked and lost no surface, but it saved no GPU time in the plaza.** With every effect on, it added 0.10 to 0.92 ms to the median frame. The GPU checks have not been repeated on this base.

## What changed

- `detail::dress` adds `OcclusionCulling` with the depth and normal prepass whenever ambient occlusion or contact shadows are on. Low detail has none of the three.
- Houses, trees and their cards fade over 4 m instead of switching. Both detail sets share one range and one noise value per pixel, so each pixel shows exactly one of them.
- Houses whose bases share a 16 m × 16 m cell are drawn as one block per finish, except glass. Over the test regions, 453 houses became 283 blocks and the near-set entities fell from 2,868 to 2,012 (30%).
- Glass stays per house. `room.wesl` reads each house's origin and footprint, so glass from two houses cannot share a mesh. The original commit predates that shader and merged glass too, which gave 1,842 entities.
- Room glass uses the shared fade in its color pass and prepass.
- Render QA has a seventh timing case, `live`: every effect with culling, as played.

## Commands

Every build used `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`. The cargo test and clippy runs were made just before the commit, on the same sources.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B tools/audit_shaders.py --strict` | 15 shaders | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p test_audit_shaders.py` | 27 | 0 | 0 |
| `cargo test --locked -j 1 -p elnath_client --bin elnath_client` | 1,235 | 0 | 9 ignored |
| `cargo clippy --locked -j 1 -p elnath_client --bin elnath_client --tests -- -D warnings` | pass, exit 0 | | |
| `cargo fmt -p elnath_client -- --check` | pass, exit 0 | | |
| `tools/audit_provenance.py`, `tools/audit_privacy.py` | pass, exit 0 | | |

## GPU checks on the earlier base

These runs used the original commit 754aca0 on 381e1538. **They were not repeated after the rebase.** The Wave 5 rollup runs the GPU checks on the combined head.

`fit` recorded `gpu_culling: true`. In four headings the culled and unculled frames differed from the frame without a prepass by the same pixel counts: 4 visible pixels in one heading and 0 in the others, with a limit of 20. All 18 avatar poses had no holes.

`timing`, 1920×1080, 300 frames per case, one run:

| GPU p50 ms | Prepass | Prepass and culling | Every effect | Every effect and culling (play) |
|---|---|---|---|---|
| Midday, clear | 31.83 | 32.48 | 34.25 | 35.17 |
| Night, rain | 32.13 | 32.89 | 33.90 | 34.00 |
| Dusk, rain | 32.71 | 32.83 | 34.26 | 34.37 |

The depth pyramid (0.20 ms), the late culling pass (0.18 to 0.20 ms) and the late prepass (0.05 to 0.06 ms) all ran, so both phases are active.

## Callers checked

- `main::stream` calls `atmosphere::spawn` and `scenery::spawn`. The live stream test checks every fade range, the near part count and the entity budget of 120.
- `atmosphere::illuminate` sets the lamp glow on both the paper and the room glass. Its tests read the new paper material.
- `detail::dress` is covered by tests of each effect combination and of F9.

## Limits

- The rebased shaders passed the static audit but were not compiled on a GPU. That includes the new fade in `room.wesl`.
- `docs/ARCHITECTURE_MAP.md` and the other indexes are unchanged, so `generate_architecture_map.py --check` reports the map as stale. The rollup updates them.
- No person played this build.
- The timing is one run of a debug build. The absolute times are far above the release times in the [earlier evidence](2026-12-24-perf-gpu-soft-tissue-culling.md) and must not be compared with them. The differences are small enough that noise may account for part of them.
- No release timing and no before-and-after timing against the base was made, so the effect of the house blocks on frame time is unknown.
- The view is one spot in the plaza. A dense street behind a near wall was not timed.
- No check looks at a house or tree part way through its fade on the GPU. The fade maths has CPU tests, and the shader variants compiled and drew.
- A house in a shared block can keep its full trim out to 34 m plus twice the block's reach.
- Shadow passes draw both detail sets inside a fade.

## Report hashes

Reports stay in the system temp directory.

- `fit`: `bb0e70dd86e2254a7f2449cfb16a2660d073d9e098e1b527063e3f89688dcc74`
- `timing`: `2a94724ac5f38172cba44d62665d4a4598126b0aafc8330a76a5cc56e724bca3`
