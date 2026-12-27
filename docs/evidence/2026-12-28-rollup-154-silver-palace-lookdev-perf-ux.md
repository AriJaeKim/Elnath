# Silver Palace look development, client efficiency and controls

- Date: 2026-12-28 JST
- Tested commit: `656a97f062f27c301d54d19c278a50e9f0374cdf`
- Base: `main` at `afea0127688a46535333d012590c750f0983562b`
- Host: Windows, Ryzen 7 7800X3D, unoptimized dev and test profiles with debug info off

## Inputs

Fetched the 11 remote tips and checked each object ID before merging. The CCD prefix resolved to the full ID below. The repository rollup tool merged them in this order without conflicts. The implementation commit combines that tree with the fog correction, desktop horizon wiring, regression check and refreshed indexes. The next commit adds only this report.

| Source branch and slice evidence | Verified tip |
|---|---|
| [`feat/lookdev-silver-palace-interior-windows`](2026-12-27-lookdev-silver-palace-interior-windows.md) | `ffd1ddce11602d7eea2540d033d37ddef2d59500` |
| [`feat/lookdev-silver-palace-ltc-sheen`](2026-12-27-lookdev-silver-palace-ltc-sheen.md) | `ddf8d6c0b156e00da1c6371da62705b2259330eb` |
| [`feat/lookdev-silver-palace-wet-cobble-streaks`](2026-12-27-lookdev-silver-palace-wet-cobble-streaks.md) | `6c04bb1937a47a6133827808ba4747737422b7c5` |
| [`feat/client-gpu-wave-g0-sky-lake-voronoi`](2026-12-27-client-gpu-wave-g0-sky-lake-voronoi.md) | `4658cfbfa7b9cb13b9d715b44f3bfd78510ff386` |
| [`feat/client-perf-wave-c0-grass-and-svf-prune`](2026-12-27-client-perf-wave-c0-grass-and-svf-prune.md) | `9f1a9525a352945f87f9ed41407b4b4ad0630c5d` |
| [`feat/client-polymath52-tight-tree-impostors`](2026-12-27-client-polymath52-tight-tree-impostors.md) | `69b693bda44a0125ea1b635b42a455b2e91a7c2f` |
| [`feat/client-polymath55-studio-telephoto-portrait`](2026-12-27-client-polymath55-studio-telephoto-portrait.md) | `c55f2b45b23b1424b94f8565a4399351aaea2a2e` |
| [`feat/secondary-ccd-tight-inclusion`](2026-12-26-secondary-ccd-tight-inclusion.md) | `7ec4a0254bd313c0737f5b07bf97374472c3555a` |
| [`feat/client-perf-wave-c1-vfx-idle-and-skin-dedup`](2026-12-27-client-perf-wave-c1-vfx-idle-and-skin-dedup.md) | `ef5e2e02f929538681a0c0d10ce577fa91222314` |
| [`feat/client-audio-ring-limiter-and-split-buses`](2026-12-27-client-audio-ring-limiter-and-split-buses.md) | `c0b243fd5bf7444564a5864e5f8eb3457afd5f3a` |
| [`feat/client-holistic-civics-ux-and-16-cards`](2026-12-27-client-holistic-civics-ux-and-16-cards.md) | `c6e1b8d65943c7d9c70e98fd13343f5d2eb6b5c2` |

## Commands

The build used `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, empty `RUSTC_WRAPPER`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`. The runner sampled RAM and CPU before launch with limits of 85% and 95%, and a RAM stop above 90%. An initial dependency warm-up stopped when Windows dropped the empty wrapper setting. The verification processes received the empty variable explicitly. The first suite stopped after `gamepad_and_keyboard_submit_identical_intents` failed. The old fixture left Civics open on the controller while the keyboard was in gameplay. The corrected fixture checks both transitions on both devices before the rebound hotbar. Low disk space interrupted a subsequent client link and the first standalone worldgen hash build before tests ran. The retry compressed generated artifacts and used `_LINK_=/DEBUG:NONE` for MSVC. The map was generated before commit with `python -I -B tools/generate_architecture_map.py`.

| Command on the implementation commit | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | exit 0 | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | exit 0 | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client live::tests::gamepad_and_keyboard_submit_identical_intents -- --exact` | 1 | 0 | 1,114 filtered |
| `cargo test -p elnath_client --all-targets` | 1,109 | 0 | 24 marked ignored, 0 filtered |
| `cargo test -p elnath_worldgen --test horizon_hashes` | 1 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | exit 0 | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | 12 shaders including `room.wesl`, 0 warnings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | 60 assets, 898 crates | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | exit 0, 0 findings | 0 | 0 |
| `python -I -B tools/audit_locales.py` | exit 0 | 0 | 0 |
| `git diff --check` | exit 0 | 0 | 0 |
| `git diff --check afea0127688a46535333d012590c750f0983562b..HEAD` | exit 0 | 0 | 0 |

The client total spans 4 target summaries. The main binary passed 1,106 tests and ignored 9. `motion_qa` passed 3 and ignored 8. `qa_suite` and `render_qa` ignored all 3 and 4 tests respectively. Ignored tests include opt-in profiling, audio device tests and desktop Vulkan captures. The focused parity check is included in the full run. Raw client test output SHA-256 is `5d35f0dbeb150905048881852b0be6d9e8a0afbf18a9027b831ae4b1d173318c`. Strict shader audit output SHA-256 is `820c35b59dc6891aaf35f35ff218e9897e26729e82647a941749e3a8d7d7f5f8`.

## Review fixes and Python verification

On `982224ccdbd12e80c8a1ac465e008e7acb477991`, the locale test expects 225 keys across eight panels per locale, including 64 Civics keys (P1). The two previously failing assertions now pass. The backlog, feature catalog and systems list restore UTF-8 punctuation and symbols (P2). The catalog also distinguishes desktop `Update` from server ticks (P3). A settled, unchanged horizon that needs no redraw returns before `drain` and `request`.

- The CI loop ran `python -I -B -m unittest discover -s tools -p "<filename>"` separately for all 24 standard-library `tools/test_*.py` files. **431 passed, 0 failed, 0 skipped**. Only `tools/test_textures.py` was excluded because it requires Pillow. Combined output SHA-256 including file names is `89588c4793bef512571aa01eb3ff1ade49fcf21c570da2020eb9aa8fa39b9d70`.
- The architecture map check, locale audit, privacy audit and `git diff --check` against the base passed. Added lines contained no Windows hostnames or user paths. The documentation scan found no remaining corrupted symbols.
- `python -I -B tools/audit_provenance.py --check` rejected the unsupported flag (exit 2). The documented command `python -I -B tools/audit_provenance.py` passed with the dependency graph checked and no errors.
- The delta from `656a97f0` contains only documentation and the Python locale test. The Rust and shader results above come from that implementation commit. No Cargo build ran during this follow-up.

## Wave C1 CPU measurements

Two attempts to link the timing probe into the full client test binary hit the free-space guard. A temporary library test target (source SHA-256 `e7a9f1102d801f25f7c86c2fb2fd201f77e59daa57c162497a16d4663af18fc3`) isolated the original SakugaPool methods and Bevy systems with the same workspace dependencies. It compiled the base and implementation methods into the same test binary, removing test-only visit counters on both paths. `cargo test -p elnath_client --lib rollup_timing -- --nocapture` ran two probes. Each used one warm-up and 11 measured paired rounds, reversing order each round. Figures are median CPU-side elapsed time from `Instant`. No GPU or frame-time inference follows from these debug measurements.

| Operation | Base | Rollup |
|---|---:|---:|
| Idle `SakugaPool::step` | 1,049.74 ns | 9.47 ns |
| Idle step plus `build_draw_batches` | 4,675.36 ns | 84.23 ns |
| One `normalize_skins` run over 16 simultaneous rigs | 28.518 ms | 1.794 ms |

- Each idle round timed 100,000 calls per variant on an empty 512-slot pool seeded with 17 at 1/60 s. Inputs and batch results passed through `black_box`. The ordinary regression tests count 122,880 slot visits → 0 over 60 steps with batch builds and check recovery after hit-stop and expiry.
- Both registered Bevy systems saw the same 32 new skinned parts in one update. The two shared mesh assets contained 42,464 and 4 valid rows of four equal weights. Spawn and despawn were outside the timed section. Row checks fell from 679,488 to 42,468 for this same-update fixture only. Changed meshes are checked again on later updates.
- Harness output SHA-256 is `d27db56ad3b7313608eacc7df40fa4361ac269f9153692e82c1fa780e123112e`. The temporary harness was removed and tracked sources checked against the implementation commit.

## Callers checked

- `Facade::build`, `scenery::spawn` and `atmosphere::illuminate` exercise shared room tags, glass and emission. `hour_and_haze_match_the_world_shader` checks the fog ratio and its use on reflected sky alone. The correction adds no material binding or uniform. Silk material selection and white-furnace tests cover wool and velvet in Hybrid and Endfield.
- Masonry CPU fixtures measured 4,110 → 1,462 wet regions and 117.3 → 188.5 mm longitudinal highlight width. Sky ridge, lake ring and plaza caustic tests cover the shader shortcuts. The 0-ULP Voronoi result covers 10,000 CPU cells only.
- Grass and SVF tests count 99.45% fewer footprint comparisons and 96.95% fewer wall-ray calls on the fixture. Positive bilinear footprints fell from 453 to 0 across cottages and forges. Tree cards reduce projected candidate area by 39.44% and 41.31% at the cost of six triangles instead of two per tree.
- `Horizon::with_workers` now calls `Prefetcher::for_horizon`. The worldgen test checks 48 → 24 hashes and identical serialized neighbors. The live crossing test checks save parity. Studio key 5 and Face 120mm share the lens toggle, with 11.380° at full pullback and a 0.25 m terrain clearance guard.
- The tight-inclusion module has query tests only. Across 20,000 seeded vertex–face and edge–edge sweeps, no returned bound was late and no known contact was missed. Invalid inputs and exhausted budgets may stop early. The earlier slice anticipated wiring into `Cloth::separate`. That integration is still pending.
- The sound mixer tests cover F2–F5 group routing and master mute. The mirrored history and quiet limiter match 16,384 stereo frames. The shortcuts are in the README but absent from in-game help. Civics controller, solo journal and Lightyear checks cover independent selectors, up to 16 cards, action edges and neutral commission units in both locales.

## Limitations

Hosted CI skips `elnath_client` Rust checks. The client checks above ran locally. No hidden GPU run, GPU captures, 1080p GPU timing, device listening session or human playtest was performed. The full workspace suite and independent combined-head review are outside this run. No simulation, save schema or wire protocol changes.
