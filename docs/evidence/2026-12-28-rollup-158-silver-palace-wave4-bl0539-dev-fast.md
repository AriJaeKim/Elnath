# Silver Palace Wave 4, 60 Hz combat and dev-fast: GPU run

- Date: 2026-12-28 JST
- Tested commit: `442e7f3b84bd86c72310498738590910c4bb4101`
- Base: `main` at `430d84fc8af5b40c72c2a334894219d79aa0c5ee`. The rollup is two commits, `b6cce3e2` and then the tested commit.
- Host: Windows 11, Ryzen 7 7800X3D, RTX 2080 Ti, driver 621.40, release build with debug info off

All six hidden Vulkan captures exit 0 on the tested commit, and so do the 8 `motion_qa` and 3 `qa_suite` integration tests. No GPU fix was needed. The commit after the tested one changes documentation only. **No person played this build.**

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
| `elnath_client --motion-qa RUN-motion` | pass (exit 0), 1,200 sampled frames, 0 skipped ticks | 0 | 0 |
| `motion_qa` test binary, `--ignored --nocapture --test-threads=1` | 8 | 0 | 3 filtered out, not marked ignored |
| `qa_suite` test binary, `--ignored --nocapture --test-threads=1` | 3 | 0 | 0 |

`cargo test --locked --release -j 1 -p elnath_client --test motion_qa --test qa_suite --no-run` built the two test binaries. They were then started directly from `crates/elnath_client`.

A keyword search of the six capture logs for errors, warnings, panics and validation messages found nothing. `silk.wesl`, `lantern.wgsl` and `masonry.wesl` therefore compiled and drew on Vulkan without a logged error. Vulkan validation layers were not requested or confirmed active, so this is not a validation layer result. The `motion_qa` tests log four errors, all from tests that check a failed readback, a missing spring group and a wrong inventory.

RAM peaked at 85% and CPU at 73% in samples taken every 5 s or so during the captures. The holdout capture was too short to sample. Load was not sampled during the builds or the two test binaries.

## GPU time

`render_qa` at 1920×1080, 300 frames per case, in milliseconds. The limit is a p95 of 16.6 ms, and all 18 cases are under it. The highest is 10.77 ms.

| Case | Midday/Clear p50 / p95 | Night/Rain p50 / p95 | Dusk/Rain p50 / p95 |
|---|---|---|---|
| `low` (SMAA High) | 8.27 / 8.45 | 10.36 / 10.66 | 10.50 / 10.64 |
| `smaa` (Ultra) | 8.46 / 8.65 | 10.15 / 10.42 | 10.52 / 10.75 |
| `prepass` | 8.38 / 8.76 | 8.68 / 8.89 | 8.98 / 9.21 |
| `shading` | 9.91 / 10.23 | 9.94 / 10.10 | 10.17 / 10.43 |
| `full` | 9.09 / 9.52 | 9.89 / 10.03 | 10.47 / 10.77 |
| `culled` | 8.53 / 8.80 | 9.11 / 9.25 | 9.54 / 9.85 |

These are GPU times. The CPU frame time recorded beside them had a p95 between 20.1 and 31.6 ms, so this run does not show 60 frames per second. The base was not timed, so the cost of Wave 4 itself is unknown.

## Image and motion checks

| Check | Result | Limit |
|---|---|---|
| Prepass holes, 18 views | 0 pixels | 0 |
| Plaza against the prepass, 4 directions | at most 10 visible pixels | 20 |
| Clipped pixels, 12 play views | 0% | 1% |
| Near-black pixels, 12 play views | at most 0.65% | 15% |
| Face against a rainy night | 3.50 close, 4.73 full body | at least 1.5 |
| Lamp highlight slide on wet paving at dusk | 0.33 m, and none at midday | at least 0.15 m |
| Flashing paving pixels in a slow pan | 0.0014% | 0.1% |
| Body dimming from sun to shade | 48.5% | at least 35% |
| Largest shade step on the face | 0.40 | 0.5 |
| Holdout crown and mirror checks | tune and holdout pass, no errors | |
| Motion joint continuity | session, heading, idle, walk and run pass | |

All three styles stop at tick 180 with replay digest `56013cb33b4ecef456df055248ad42845d77bb29f7b72ba3b61145e660b3a4d9` and atlas digest `19b7f5c5f4db6c09251300018f88fd7d2d8cbbace408f42f373ded60d7b3b494`. The holdout capture gives the same replay digest. The `qa_suite` tests also replay the atlas without a renderer and compare the digests. ZZZ drew 251 outlines. Hybrid and Endfield drew none.

An agent looked at eight stills: five from `qa_suite` across the three styles and three from `render_qa`, one of them the bare face it uses as a mask. Nothing was missing or visibly broken. Skin took warm light near lamps, the irises had clear pupils, and streaks, splashes and lamp reflections were visible. This is not a judgement of the look.

## CPU checks

These were rerun for this report on the tested commit:

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | 12 shaders, 0 errors, 0 warnings | 0 | 0 |
| `python -I -B tools/test_audit_save_compat.py` | 14 | 0 | 0 |
| `python -I -B tools/test_dev_fast.py` | 17 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |

These were **not rerun here**. The rollup's author reported them from the earlier CPU run, whose logs were not checked for this report:

| Check | Reported result |
|---|---|
| Headless crates | 1,054 of 1,054 |
| `elnath_client` binary tests | 1,225 of 1,225 |
| Clippy with `-D warnings` | clean |

## Report hashes

SHA-256. The images, reports and logs stayed outside Git and are deleted after this run.

| File | SHA-256 |
|---|---|
| Release `elnath_client.exe` | `1cc9a370f29c3ea1a1a46289bf6af568b34ff68511b34d9607119054b1b77f6b` |
| `render_report.json` | `114de49db689c0b4322b384232bb20989b9f48b6f0d16bcc2002da2e188a62bf` |
| Hybrid `qa_report.json` | `fd5f686518eea472fa5798427c2c5746dbae4c9174ef64b68ad0465e92853ee9` |
| Hybrid inspection | `228e79364eb4b4470803123281ad6878a9e31a064eea760f86e82f9b7b868b24` |
| Endfield `qa_report.json` | `40c3555d969d23a8f3146e106446779bba3e1180de3abc04c1a73d0e4c9a594e` |
| Endfield inspection | `df22526290f725f6dc5afc824fbd5c2ef7da2d8f159910d830d9a19c53c3364c` |
| ZZZ `qa_report.json` | `3107179ab923918b31e05e8431d1a61675ff45819d860717fcab39be0c296d11` |
| ZZZ inspection | `52f0deef123b3820d9398851b6398419954fca95440771da9370c24f77e07a41` |
| Holdout `qa_report.json` | `b680670d91903f25bd6e4bc3a0da1144f9a98d557bcd856d447bef2efc72c3e6` |
| `motion_report.json` | `bb72877395514592dea2b5c7dbbcc7afc986385488a9636182cac6e02809b395` |
| `motion_qa` test output | `635d34e81182c82350310431ac12d9890147c7c4d2a3a745968b6266893dbeaa` |
| `qa_suite` test output | `ca03eeffca7bdfcb20ff0da3aaf6b17f6b3d41260757c6e0dddbbda068da304c` |

## Callers checked

- `atmosphere::illuminate` → `lantern.wgsl` → `silk.wesl`: drawn on Yura in all three styles under dusk and night lamps.
- `silk::dress` → `silk.wesl` `corneal_refraction`: drawn on Yura's mapped irises.
- `masonry::soak` → `atmosphere::bake_rain_mask` → `masonry.wesl` `rain_exposure`: drawn in the dusk and night rain views.
- Region simulation with the 60 Hz windows: digests match a replay without a renderer. The capture scripts gather, move and jump. They do not strike or dodge.

## Limitations

- No human playtest. Skin, eyes, rain, strike and dodge timing, and camera shake still need one.
- No gate isolates lamp scatter, corneal refraction or the dry area under roofs. Their numbers come from CPU tests. The captures show that they draw and stay within the general limits.
- No image or timing comparison with the base.
- Practice combat, hitstop and camera shake were not captured.
- The `render_qa` integration tests were not run. The full `--render-qa` capture ran all four parts and applied its own limits.
