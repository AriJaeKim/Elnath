# Rollup 160, material identity, occlusion culling and cloth stability: GPU run

- Date: 2026-12-29 JST
- Tested commit: `ad6081c39ab086d52957572bb57a95ea377c8a2f`
- Base: `main` at `ba25f4c848e8dd26dcfc9985a17e8c197b5c7407`
- Host: Windows 11, Ryzen 7 7800X3D, RTX 2080 Ti, driver 621.40, release build with debug info off

All six hidden Vulkan captures exit 0 on the tested commit. **One of two extra timing runs failed**: at midday, `shading` added 3.64 ms at p95 against a limit of 3 ms. The other extra run passed. Medians agree across all three runs, so this looks like unsteady p95 measurement ([details](#the-failed-repeat)).

The rollup costs frame time. `full` gained 0.8 to 1.9 ms of median GPU time over the base, and moving cloth costs about 40% more CPU time. Every case stays under 16.6 ms.

**Code changed after the tested commit.** Two follow-up commits with review fixes, `154c2a71` and the commit that adds this note, changed `silk.wesl`, `silk.rs`, `cloth.rs`, `clock.rs`, `spring.rs`, `soft_tissue.rs`, `detail.rs` and `render_qa.rs`. Those edits have no fresh GPU capture and no new cloth timing yet. Every head measurement below is from `ad6081c3`.

This was a hidden GPU run. **No person played this build.**

Slice evidence: [BL-0506](2026-12-27-hiz-occlusion-lod.md).

## GPU commands

The build used `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, an empty `RUSTC_WRAPPER`, `CARGO_PROFILE_RELEASE_DEBUG=0` and `RUST_TEST_THREADS=1`. Captures ran one at a time with nothing building. `RUN` is a fresh path in the system temp folder.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo build --locked --release -j 1 -p elnath_client --bin elnath_client` | pass (exit 0) | 0 | 0 |
| `elnath_client --render-qa RUN-render` | pass (exit 0), `failures` empty | 0 | 0 |
| `elnath_client --qa-suite RUN-hybrid --render-style hybrid --inspect-json RUN-hybrid.json` | pass (exit 0), 20 images | 0 | 0 |
| `elnath_client --qa-suite RUN-endfield --render-style endfield --inspect-json RUN-endfield.json` | pass (exit 0), 20 images | 0 | 0 |
| `elnath_client --qa-suite RUN-zzz --render-style zzz --inspect-json RUN-zzz.json` | pass (exit 0), 20 images | 0 | 0 |
| `elnath_client --qa-holdout RUN-holdout` | pass (exit 0), 4 tune and 2 holdout views | 0 | 0 |
| `elnath_client --motion-qa RUN-motion` | pass (exit 0), 0 skipped ticks | 0 | 0 |
| Extra: `--render-qa RUN-render2 --render-qa-part timing` | | **1** (exit 1) | |
| Extra: `--render-qa RUN-h3 --render-qa-part timing` | pass (exit 0) | 0 | 0 |
| Extra, base build: `--render-qa-part timing`, twice | 2 | 0 | 0 |

A search of the six capture logs for errors, warnings, panics and validation messages found nothing. No shader error was logged for `silk.wesl`, `fade.wgsl`, `fade_prepass.wesl`, `pane.wesl`, `masonry.wesl` or `room.wesl`. Vulkan validation layers were not requested, so this is not a validation layer result.

RAM peaked at 79% and CPU at 76% in samples taken about every 5 s during the six captures.

## GPU time

`render_qa` at 1920×1080, 300 frames per case, p50 / p95 in milliseconds, from the full capture. All 21 cases are under the 16.6 ms p95 limit. The highest is 14.32 ms here and 14.43 ms across all three runs.

| Case | Midday/Clear | Night/Rain | Dusk/Rain |
|---|---|---|---|
| `low` (SMAA High) | 8.70 / 10.82 | 10.96 / 12.30 | 11.30 / 13.55 |
| `smaa` (Ultra) | 8.99 / 11.11 | 11.11 / 12.45 | 11.15 / 13.42 |
| `prepass` | 8.84 / 11.08 | 9.53 / 11.83 | 10.22 / 12.40 |
| `shading` | 10.71 / 13.05 | 11.26 / 13.49 | 11.89 / 14.20 |
| `full` | 9.96 / 12.30 | 11.65 / 14.02 | 11.53 / 13.80 |
| `culled` | 9.06 / 11.21 | 10.22 / 12.41 | 10.26 / 12.56 |
| `live` (`full` with occlusion culling) | 10.88 / 13.25 | 11.95 / 14.30 | 12.05 / 14.32 |

At the tested commit, play culled as `live` does. Since `154c2a71`, play matches `full`: occlusion culling is off by default.

These are GPU times. The CPU frame time beside them had a p95 between 19.6 and 32.1 ms, so this run does not show 60 frames per second.

### Against the base

The full capture and the failed repeat ran first. Then came base, head, base, all in one night. Median GPU ms:

| Case | Light | Base, 2 runs | Head, 3 runs |
|---|---|---|---|
| `full` | Midday/Clear | 9.13, 9.09 | 9.96, 9.86, 9.95 |
| `full` | Night/Rain | 9.79, 9.89 | 11.65, 11.70, 11.71 |
| `full` | Dusk/Rain | 10.59, 10.59 | 11.53, 11.69, 11.64 |
| `prepass` | Night/Rain | 8.67, 8.74 | 9.53, 9.47, 9.52 |
| `prepass` | Dusk/Rain | 9.03, 9.04 | 10.22, 10.37, 10.26 |

Every shared case is slower on the head. The timings do not say which slice is responsible.

### Culling

Culling saved no GPU time in this plaza view. `live` is `full` with culling, and its median was 0.23 to 1.09 ms higher in all nine comparisons. `culled` was 0.03 to 0.69 ms above `prepass`.

### The failed repeat

The limit compares two p95 values, `shading` minus `smaa`. In most cases a slower group of frames sits about 2.2 ms above the median and holds close to 5% of them, so p95 can land in either group. In the failed run it missed the slow group for `smaa` (9.29 ms) and hit it for `shading` (12.93 ms).

- The added median was 1.72, 1.70 and 1.87 ms in the three head runs. The failed run is the 1.70.
- The base shows the same slow group today, so this rollup did not introduce it. Its cause is unknown. The [Wave 4 run](2026-12-28-rollup-158-silver-palace-wave4-bl0539-dev-fast.md) did not show it.
- The limit was not changed. This check can fail again on this host.
- The third head run passed at 2.82 ms, close to the limit. The base added 1.37 and 1.40 ms at the median, so there is also less room than before.

## Cloth cost

`cargo test --locked --release -j 1 -p elnath_client --bin elnath_client -- cloth_cost --ignored --nocapture`, 3,000 steps of 1/120 s after 600 warm-up steps. CPU microseconds per step:

| Motion | Head step | Head display fit | Base step | Base display fit |
|---|---|---|---|---|
| Rest (asleep) | 0.08 to 0.15 | 0.09 to 0.17 | 0.09 to 0.12 | 0.09 to 0.12 |
| Running | 1,367.93, 1,231.80, 1,248.92, 1,338.59 | 44.92 to 49.48 | 939.32, 906.46, 901.24 | 30.62 to 31.89 |

There were no heap allocations per step. The first head run may have overlapped the Python tests. The other three ran on a quiet host. At 120 steps per second, running cloth would take about 2.5 ms of CPU time in each 60 Hz frame. This cloth is opt-in with `--secondary xpbd`.

## Image and motion checks

| Check | Result | Limit |
|---|---|---|
| Prepass holes, 18 views | 0 pixels | 0 |
| Plaza with prepass, and with culling, 4 directions each | at most 10 visible pixels, same with and without culling | 20 |
| `gpu_culling` | true | true |
| Clipped pixels, 12 play views | 0% | 1% |
| Near-black pixels, 12 play views | at most 0.59% | 15% |
| Face against a rainy night | 3.51 close, 4.87 full body | at least 1.5 |
| Lamp highlight slide on wet paving at dusk | 0.24 m, and none at midday | at least 0.15 m |
| Flashing paving pixels in a slow pan | 0.0086% | 0.1% |
| Largest shade step on the face | 0.38 | 0.5 |
| Body dimming from sun to shade | 48.9% | at least 35% |
| Holdout crown and mirror checks | tune and holdout pass, no errors | |
| Motion joint continuity, tune and holdout views | pass, no errors | |

All three styles stop at tick 180 with replay digest `56013cb33b4ecef456df055248ad42845d77bb29f7b72ba3b61145e660b3a4d9` and atlas digest `19b7f5c5f4db6c09251300018f88fd7d2d8cbbace408f42f373ded60d7b3b494`. The holdout capture gives the same replay digest. ZZZ drew 251 outlines. Hybrid and Endfield drew none.

An agent looked at six stills across the three styles. Nothing was missing or visibly broken. This is not a judgement of the look.

## CPU checks

Rerun for this report on the tested commit:

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `elnath_client` binary tests, release test build | 1,267 | 0 | 9 ignored |
| `python -I -B -m unittest discover -s tools -p <file>`, 25 of 25 standard-library suites | 448 | 0 | `test_textures.py` not run, as in CI |
| `python -I -B tools/audit_shaders.py --strict` | 15 shaders, 0 errors, 0 warnings | 0 | 0 |
| `cargo clippy --locked -j 1 -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |

## Report hashes

SHA-256. The images, reports and logs stayed in the system temp folder, outside Git.

| File | SHA-256 |
|---|---|
| Release `elnath_client.exe` | `554249e0911dd287988e51e9ade0f1bcafaa4a30ece297007b9a46f233cda19b` |
| `render_report.json` | `e99822f55e95443bb9c50292c28a99fd5908da89e211d9814966a546bdbba89c` |
| Hybrid `qa_report.json` | `80d735a3ac89a0377fdbc2a75721c4a4ee0a118129ebd87930c6037704a07ffd` |
| Hybrid inspection | `b84c6cc93a664a9b3040c3953eff8986cf49622dc3e1a8f63c56600dc5a379c0` |
| Endfield `qa_report.json` | `7ea3c4e9f17d4f71078ef4c15505c36ba4771a528ac9e8c68d0638940333e88c` |
| Endfield inspection | `0f3b956ce94747adae291d21efd993325ca0a25da00e2df88c4939b3116ba770` |
| ZZZ `qa_report.json` | `e30c2e6647bd3dc0c27b8e4ce654e419dce466eab7b8bd195d1e965d29082e7e` |
| ZZZ inspection | `67565b5fd9b39d38a8d2398dc72b5da76b325364430ad28514a8d82750df5b3f` |
| Holdout `qa_report.json` | `adb647e729adf53133c5c684606f75c1d358eba15211bcae77aad8ed686f7b76` |
| `motion_report.json` | `152533d94edccde8dc12a52475b2781e5b34e7762c3c8f3dcb41bac9dcc28998` |
| Extra head timing, failed | `e77f05d059f689f4b736cbb90d0133be1f31db46cf4e956424039785cf3f7320` |
| Extra head timing, passed | `be36dde5f8e84699197a2a57637f0d6e98d604583196c7fb02e892e074f9f597` |
| Base timing, first | `14f2aa7c8cd0bcb2ff5b3981a20fbcf33b0b56324060eb29113cdf0c9f3e5e43` |
| Base timing, second | `3972263a36e8f71c77e8c583385d7687d413184c4ebe601a49f1c9e7a2d7262a` |

## Callers checked

- `silk::dress` → `silk.wesl`: drawn on Yura in all three styles.
- `render_qa.rs` → `OcclusionCulling`: `live` ran the late prepass and late mesh preprocessing passes. Only Render QA adds the component now. `detail::dress` no longer does.
- `scenery::spawn` → `facade::blocks` → `fade::crossfade`: houses, room glass and trees drew in the plaza and facade views.

## Limitations

- No human playtest. Fabrics, the house fade and cloth in fast motion still need one.
- No gate isolates Rank 8 fabric highlights at distance. CPU tests cover them.
- No gate checks a house or tree part way through its fade.
- The captures used the stock secondary motion, with no simulated cloth. BL-0508 cloth and springs under `--secondary xpbd` were not drawn on the GPU.
- The timing view is one spot in the plaza. A dense street behind a near wall was not timed.
- The `render_qa`, `qa_suite` and `motion_qa` integration tests were not run. The client captures applied their own limits.
