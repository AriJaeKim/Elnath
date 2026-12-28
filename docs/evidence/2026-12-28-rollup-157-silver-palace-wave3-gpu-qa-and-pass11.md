# Silver Palace shadows, haze and edges, GPU QA fixes and Pass 11

- Date: 2026-12-28 JST
- Tested commit: `26f732b27ddb39bb99d8b89a3c2cf19f91b71649`
- Base: `main` at `a7e646a05db14d494c5d527f3cd365b2b4588ff3`
- Host: Windows 11, RTX 2080 Ti, driver 621.40, unoptimized dev and test profiles with debug info off

All CPU gates and all three hidden Vulkan suites pass on the tested commit: `qa_suite` 3 of 3, `render_qa` 4 of 4 and `motion_qa` 8 of 8. The seven Vulkan tests that failed in [#156](2026-12-28-rollup-156-silver-palace-wave2-and-holistic-ux.md#gpu-failures) now pass. No person played this build.

## Inputs

`tools/rollup_merge.py` merged the five slices in this order. Each tip is an ancestor of the tested commit. The commit after it adds only this report.

| Slice evidence | Verified tip |
|---|---|
| [GPU QA suite and hip jump](2026-12-28-fix-gpu-qa-suite-and-motion-hip-jump.md) | `9eeb03c61eaaa82d1cec74be3506abca9d95ceb1` |
| [Rank 4 shadows and haze](2026-12-28-lookdev-silver-palace-rank4-shadows-haze.md) | `725835a98714084ab5daf1e4cbef7938f559002e` |
| [Rank 1 edge stability](2026-12-28-lookdev-silver-palace-rank1-edge-stability.md) | `2f720fcbbd6dddd76d08c7c78147ba078573adfc` |
| [Pass 11 C33 and E32](2026-12-28-client-holistic-pass11-c33-e32.md) | `461ec120179841638dfd9c806963dae50315a923` |
| [Pass 11 A31 and F32](2026-12-28-client-holistic-pass11-a31-n32-f32.md) | `b7a3581f10e11116eec9c69595a56d5264e5a1f3` |

Only `docs/ARCHITECTURE_MAP.md` conflicted. It was regenerated.

The tested commit adds these integration changes:

- `crates/elnath_client/tests/render_qa.rs`: expects 18 timing cases instead of 15, for the new SMAA case at each of three scenes.
- `assets/PROVENANCE.json`: new hashes for the two locale files.
- `tools/test_audit_locales.py`: 261 base keys per locale instead of 259, for the two workshop messages.
- Rank 4 slice report: a host name replaced by the operating system name, because the privacy audit failed on it. The name remains in the slice branch's history.
- Feature catalog, systems list, backlog and tool ruleset updated for the five slices.

## Commands

The build used `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, an empty `RUSTC_WRAPPER`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`. Clippy and the four-crate tests used their own target directory. At most two heavy jobs ran at once. The GPU suites ran one at a time with nothing else building and no `llama-server.exe` running.

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked --no-fail-fast -p elnath_core -p elnath_worldgen -p elnath_sim -p elnath_net -- --test-threads=2` | 1,028 | 0 | 39 marked ignored |
| `cargo test --locked --no-fail-fast -p elnath_client --bin elnath_client -- --test-threads=2`, in two groups | 1,208 | 0 | 9 marked ignored |
| `python -I -B tools/audit_shaders.py --strict` | pass (exit 0), 12 shaders, 0 warnings | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0), 261 base and 242 panel keys per locale | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_architecture_map.py"` | 9 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_audit_locales.py"` | 23 | 0 | 0 |
| `git diff --check a7e646a05db14d494c5d527f3cd365b2b4588ff3..HEAD` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --test qa_suite -- --ignored --nocapture --test-threads=1` | 3 | 0 | 0 |
| `cargo test --locked -p elnath_client --test render_qa -- --ignored --nocapture --test-threads=1` | 4 | 0 | 0 |
| `cargo test --locked -p elnath_client --test motion_qa -- --ignored --nocapture --test-threads=1` | 8 | 0 | 3 filtered out, not marked ignored |

The client group with the filters `locomotion:: live::` passed 253 with 1 ignored. The group that skips both passed 955 with 8 ignored. Together they are the 1,217 tests the binary lists, with no overlap.

The ignored tests are release timing profiles, long sweeps, eight live PostgreSQL tests and three client tests that need a sound device or a GPU crowd scene. None of them ran.

**CPU guard exceeded.** RAM peaked at 72.3%. 22 of 389 samples, taken every 10 s or so, were at or above the host's 95% CPU limit. 18 of them were consecutive, about 3 minutes while two test groups ran together. The jobs were not stopped. Three more samples fell during the GPU suites.

Output SHA-256: four-crate tests `c7570f5a96e6079a1f21cb7a096c79a008819f443d9355c10ccfdcc6fa6beae0`, client groups `c871dab9ec2848dc31b49b577530042928d4bf6222dfbb4680fa5311b3ca54d8` and `e272ccc4a0e3e71df9f31bccdf0f5d282e59fa9ecf73395db9b0c62f68b5c90c`, `qa_suite` `aa90f889502b79bdeb2a4a2313d42eba8199d85864da9cdc6fd543d175e768e2`, `render_qa` `dd395ca2bb4a6f74f0a671d249691d1782402ae2f5e2e582ec62e3874ede7dfe`, `motion_qa` `9faf74abb017461c9ed4ca2ccbddba0231b4b37ace48a55066fb3e81e3b4ceae`.

## Rendering

This is the first Vulkan run of the changed `silk.wesl`, `room.wesl`, `world.wgsl` and `mist.wgsl` together. A keyword search of the three logs found no shader or pipeline error. `motion_qa` logs four errors, all from tests that check a failed readback, a missing spring group and a wrong inventory.

An agent looked at three `qa_suite` captures (Dusk/Rain facade, Night/Rain plaza, Midday/Clear front) and saw no missing material or broken geometry. That does not judge the look of the new shade, haze or edges.

`render_qa` measured GPU p95 from 30.5 to 54.8 ms at 1920×1080 over 18 cases of 300 frames. The build is unoptimized and was not compared with the base. The 16.6 ms target is unproven and needs a release build. SMAA Ultra against High changed p95 by +17.4 ms at Midday/Clear, −1.4 ms at Night/Rain and +0.1 ms at Dusk/Rain. The spread is too wide to give its cost.

## Callers checked

- `scenery::spawn` → `RoomMaterial` → `room.wesl` `through_glass` and `leaf_mask`.
- `hud::refresh` → `workshops` → `shared_workshop`.
- `Conversation::present_reply` → `Feedback::speech` → `Caption::solve`, with `pin_toast` as fallback. Callers: two in `live.rs`, three in `online.rs`.
- `RegionPlugin` → `smooth_edges` → `smaa_preset`: Ultra at Full detail, High at Low.
- `silk.wesl` `fragment` → `box_ramp` and `lobe_spread`.
- `forward.wesl`, `impostor.wesl` and `masonry.wesl` → `graded` and `haze` in `world.wgsl`.
- `horizon::match_sky` → `Air::at`. `ExposureRig` → `exposure::adapt`.
- `locomotion::pose` → `Gait::advance` and `FootPinState`. `motion_qa::record` → `split_heading`.
- `street::dress` → `medallion`. `look` `badge_geometry` → `read_badge`.
- `qa_suite.rs` → `elnath_net::load_atlas`, with the client's seed and revision.

## Limitations

- No human playtest, motion review, release build timing or live PostgreSQL run.
- Highlight shimmer in motion is unmeasured.
- Captures skip exposure easing, so they do not show that change.
- The badge check is geometric only. In 14 of 36 views the badge is under 2 pixels. Light, fog and antialiasing are not part of it.
- The iron banner from Pass 11 N32 was rejected because it displaced lamps and planters. It is not in this rollup.
- The gilded leaf depends on a fixed house position. If world generation moves the house, the leaf disappears and a test fails.
- Players cannot turn on reduced motion for captions yet. Only tests set it.
- Independent review of the combined head is outside this run.
