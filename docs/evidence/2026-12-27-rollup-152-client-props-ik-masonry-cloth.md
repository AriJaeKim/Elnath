# Carried props, tea and terrain IK, masonry and cloth

- Date — 2026-12-27 JST
- Tested commit — `0a174586e61d268208f651a656aac8b055097fa5`
- Base — `origin/main` at `a3c699892059f8d1a618b045c48b0a0029797896`
- Host — Windows 11 Pro, Ryzen 7 7800X3D, Rust 1.100.1, unoptimized dev and test profiles

## Inputs

| Reviewed slice | Remote tip |
|---|---|
| [Carried props](2026-12-27-client-149b-visible-carried-props.md) | `9f85684bae1bcab2db53f73e6c1344afe5126e7d` |
| [Tea arm IK](2026-12-26-client-149c-tea-arm-ik.md) | `8cbe2e2a934441f8be88771f641131adde4605bc` |
| [Downhill knees and stairs](2026-12-27-client-p1-locomotion-ik-knee-and-stairs.md) | `5e02c97234d2e81df1f3f036d00f12415bfb07cd` |
| [Masonry and lamp culling](2026-12-27-lookdev-p0-masonry-touching-and-lamp-cull.md) | `1b092f230c3430bfc0a0f3c541817c98f03b3c43` |
| [Material-space cloth shear](2026-12-27-client-polymath42-cloth-material-shear.md) | `8e6f68dbd3c995056147373ab8ac2a9f8b5031ad` |

All five tips are ancestors of the tested commit. The tea import conflict retained both the shared IK types and gameplay input ownership. The added and removed lines in `locomotion.rs` match the two contributing diffs, including multiplicity. The rollup regenerated the architecture map and corrected the feature, system, tool and backlog entries.

## Commands

Cargo ran serially with `RUSTC_WRAPPER` empty, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`. The focused run enabled `RUST_TEST_NOCAPTURE=1` to retain measurements. Early exploratory runs stopped at the CPU guard. The final checks used a local target with cached dependency artifacts and rebuilt the workspace crates.

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | — | — |
| `cargo clippy --workspace --all-targets -- -D warnings` | pass (exit 0) | 0 warnings | — |
| `cargo test -p elnath_client -- carried_props hand_pose locomotion ik masonry gleam cloth` | 207 | 0 | 1 release benchmark ignored, 871 filtered out |
| `cargo test -p elnath_client` | 1,055 | 0 | 24 ignored, 0 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | current (exit 0) | — | — |
| `python -I -B tools/audit_shaders.py` | 11 shaders | 0 errors, 0 warnings | — |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 findings | — |
| `python -I -B tools/audit_provenance.py` | 898 crates, 60 assets | 0 errors | — |
| `python -I -B tools/audit_locales.py` | pass (exit 0) | 0 errors | — |
| `python -I -B tools/audit_save_compat.py` | protocol 13 (exit 0) | 0 errors | — |
| `git diff --check` and `git diff --check origin/main..HEAD` | both exit 0 | — | — |

Full results by binary (passed / ignored) were 1,052 / 9 in the main binary, 3 / 8 in motion QA, 0 / 3 in the QA suite and 0 / 4 in render QA. The 24 ignored tests require Vulkan (17), release timing or benchmarks (6), or local audio output (1).

## Callers checked

- Confirmed Gather and Forge cues drive `Layer::advance`, `locomotion::pose` and `carried_props::attach`. The 125-tick fixture measured 3.38 cm peak wrist travel on Yura and 3.96 cm on Aster. The regression ceiling is 6.5 cm. The warmed test counted zero allocations across 10,000 steps. Carry tests also cover owner updates, interruption by tea and unchanged solo digests and save bytes.
- Solo T still goes through `InputOwner`. `Skeleton::tea_arms` calls `tea::Arm::hold` and shared two-bone IK for the cup and saucer. The full suite covers wrist targets, palm twist, unusable limbs and clip fallback.
- The oblique lift measured 1.306147 mm knee travel and at most 0.000123 mm ankle error. Composed partial-release turns reached 53.046867° at the hip and 90° at the knee. `locomotion::pose` kept stair height errors below 0.1 mm over 288 samples (0.000507 mm up and 0.000477 mm down).
- Masonry contact and puddle guards and the shared stone/water lamp cutoff passed CPU checks for grazing sunlight, falloff, wall-test ordering and the 592-byte uniform. The shader audit checks source contracts. The slice's branch counts do not measure GPU time.

## Cloth checks on the integration commit

`Shear::project` and `Bend::project` share the free-particle gradient bound. Shear clamps the multiplier before accumulating it or moving any particle. Its 40 mm per-projection cap at unit hip scale stays below half the tailored guide radius (90 mm). Bend retains its 0.5 mm and 0.10 rad limits.

The 15° test pins two corners of a 40 mm triangle. The first correction hit the scaled limits of 20, 40 and 60 mm at 0.5×, 1× and 1.5×. All 32 projections per scale stayed bounded, with finite multipliers and final absolute cosine below 0.000000036. The earlier 5 mm trial produced 30 crossings and 3.44% knee-lift p99 weft extension. The 10 mm trial produced eight crossings before a CPU stop. At 20 mm, jump shear reduction missed 35%. The existing thresholds stayed unchanged.

The ordered 84° knee lift at 144 Hz recorded **0 crossings across 289 displayed samples** in two seconds with the 120 Hz solver. Minimum layer clearance was 0.34040213 mm, minimum body clearance 2.2516549 mm and maximum residual 0.000016298145 mm. At 60 Hz the control with ordering disabled recorded 879 crossings. With ordering enabled it recorded zero and a 0.6700903 mm minimum layer gap. All eight ordered 60 Hz sweeps had zero crossings.

Each strain row covers 462 triangles × 240 fixed steps per solver. The control disables material shear and relaxation but keeps diagonal links and signed bends. The percentage columns measure reduction in p95 absolute cosine and p99 positive elongation on each axis.

| Motion | Control p95 | Integrated p95 | Reduction | Weft p99 | Warp p99 |
|---|---:|---:|---:|---:|---:|
| Run | 0.12227245 | 0.05749008 | 52.98% | 1.402903% | 0.339031% |
| Jump | 0.09016573 | 0.05740366 | 36.34% | 1.462126% | 0.312054% |
| ArmDodge | 0.13286981 | 0.03688187 | 72.24% | 2.817547% | 0.494528% |
| KneeLift | 0.27783805 | 0.12948072 | 53.40% | 0.875866% | 0.333846% |
| ArmRun (stress) | 0.21682136 | 0.12798481 | 40.97% | 13.009095% | 5.488837% |

## Timing and scope

The [cloth slice](2026-12-27-client-polymath42-cloth-material-shear.md) measured these optimized CPU medians before the integration clamp. They cover an active four-panel avatar at 120 Hz, excluding pose generation, display fitting and Bevy scheduling. The four-fixture aggregate was +54.9015 µs/step. Five individual motions exceeded the +120 µs target. No optimized timing rerun on the integrated commit.

| Motion | Base µs/step | Slice µs/step | Change µs/step |
|---|---:|---:|---:|
| Run | 446.8763 | 830.0721 | +383.1958 |
| Jump | 418.6275 | 636.5671 | +217.9396 |
| ArmDodge | 1933.4121 | 1118.6542 | −814.7579 |
| KneeLift | 608.9367 | 1030.5483 | +421.6116 |
| Walk | 369.6779 | 535.9817 | +166.3038 |
| Dance | 424.4733 | 577.5138 | +153.0405 |
| ArmSwing | 3316.8329 | 1385.6996 | −1931.1333 |
| ArmRun | 1732.4025 | 1306.9025 | −425.5000 |
| ArmJump | 612.4600 | 554.6575 | −57.8025 |

The slice's separate ArmRun stress test still measured 15.178525% weft and 7.736671% warp p99 elongation. The 3% gate applies only to Run, Jump, ArmDodge and KneeLift.

## Limitations

No GPU run, hidden capture, visual comparison or human playtest ran for this integration. Grip and sleeve clearance, stair motion, moving folds, wet-street lighting and the 1080p GPU budget remain open. The save audit checks schema consistency. No save format or simulation code changed. Hosted path gating skips headless Clippy and tests for this client and documentation diff. Rust results above are local to the tested commit. Combined-head review is separate from the five input reviews.

## Evidence hashes

| Artifact | SHA-256 |
|---|---|
| Focused standard output | `359e5765eab7a7ca96080cf88654703b20c9dea06d30efcc21746d6f2ad184c1` |
| Full client standard output | `369f99c3ce904a6b665ccbdb78048660f6f83a3f26d16ff677648fba4a27cd5b` |
| Clippy standard error | `d22b84b34558942728ca73b100faa71bd8a44e25df06dbaef10413ec5f519202` |
