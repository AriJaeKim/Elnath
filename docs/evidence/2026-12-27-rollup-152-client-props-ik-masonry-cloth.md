# Carried props, tea and terrain IK, masonry and cloth

- Date — 2026-12-27 JST
- Yaw and crossing tests — `7c784a3e0dee9c8c78116a289cfa6e13119bdfec`
- First forward projection tests — `c3cf09ba14a421454c484fa2e3a713d5fd763a99`
- Review fix tested — `2c9d5369a28e10ee1c8fa995c0a988ecad622897`
- Original integration tested — `0a174586e61d268208f651a656aac8b055097fa5`
- Base — `origin/main` at `a3c699892059f8d1a618b045c48b0a0029797896`
- Host — Windows 11 Pro, Ryzen 7 7800X3D, Rust 1.100.1, unoptimized dev and test profiles

## Forward projection on `7c784a3e0dee9c8c78116a289cfa6e13119bdfec`

The earlier check at `c3cf09ba14a421454c484fa2e3a713d5fd763a99` held yaw at 0° and lateral offset at 0 or 4 mm. At zero offset, lifting from 63.27 to 63.28 mm reduced knee travel from 45.224663 mm on `4211ac31` to 0.004854 mm. That result did not establish continuity at other headings. On `3349619d`, rounding in the lateral dot product flipped the selected side even during a vertical lift with **no lateral motion**. An actual sideways crossing also flipped it. The earlier 2.217 → 2.515 µs timing compared the two older implementations. This follow-up did not time the new guide.

### Why the guide stays on one side

`locomotion::pose` supplies horizontal forward from a yaw rotation. In `leg_turns` → `compensate_pelvis_drop`, let the unit hip-to-target direction be `aim = h H + y Y`, where `H` is its horizontal heading and `Y` is up. Near horizontal, projected unit up is `U = h Y − y H`. Write unit forward as `a H + b L` with lateral axis `L`. Projecting forward perpendicular to the leg gives `−a y U + b L`.

The correction adds `a (y + max(|y|, 0.01)) U` before projection when `y > −0.01`. The result is `a max(|y|, 0.01) U + b L`. Its length is at least 0.01 since `a² + b² = 1`. As `b` passes through zero, the lateral component changes continuously and the guide stays nonzero. A yaw rotation rotates the basis and preserves the coefficients. For `y ≤ −0.01` the original projection already has this form. The transported bend still blends over thigh-to-leg sines 0.001 to 0.010.

### Sweeps

`ik::tests::knee_and_ankle_stay_continuous_through_a_straight_leg` checks every step against 2 mm knee travel and every pose against 0.1 mm ankle error. Each row uses 801 poses at 0.01 mm intervals, hip at the origin and identity turns. For the lift rows the ankle starts at (0, −64, 727) mm and the knee at (0.4, −31.219, 354.6285) mm. The test rotates both points and +Z with `Quat::from_rotation_y`, then lifts from 60 to 68 mm. The 36.87° row uses the reported values directly, forward (0.6, 0, 0.8), ankle (436.2, −64, 581.6) mm and knee (213.0971, −31.219, 283.4628) mm.

For the two lateral rows at 0° yaw, an ankle offset of x mm adds x × 354.6285 / 727 mm to the knee’s x coordinate. The crossing sweeps x from −4 to +4 mm at a constant 60 mm lift. An isolated Rust probe compiled the same test inputs against both solvers (old `3349619d`, new `7c784a3e`), collecting maxima and counting steps over 2 mm in place of stopping at the first knee failure.

| Sweep | Old max step (mm) | Old steps > 2 mm | New max step (mm) | New max ankle error (mm) |
|---|---:|---:|---:|---:|
| 0° | 0.143097 | 0 | 0.005875 | 0.00030083 |
| 1° | 0.143086 | 0 | 0.005882 | 0.00029827 |
| 5° | 63.952492 | 60 | 0.005575 | 0.00029953 |
| 17° | 63.984550 | 126 | 0.006226 | 0.00031610 |
| 36.87° | 63.984901 | 80 | 0.005888 | 0.00034787 |
| 45° | 63.980164 | 20 | 0.005893 | 0.00038221 |
| 90° | 0.143093 | 0 | 0.005900 | 0.00029812 |
| 0°, 4 mm offset | 0.061853 | 0 | 0.005791 | 0.00029858 |
| 0°, sideways crossing | 45.149120 | 1 | 0.039042 | 0.00029883 |

**Zero of 7,200 steps exceeded 2 mm** after the fix. At 36.87°, the 63.66 → 63.67 mm lift moved the knee 63.984894 → 0.004888 mm. At 0°, the earlier 63.27 → 63.28 mm pair now measures 0.004897 mm. The three existing straight-leg bend sweeps also passed, with a maximum step of 1.398907 mm across 2,403 poses.

The old step counts depend on rounding. A separate probe built forward directly from sine and cosine instead of a quaternion. At 1° the old solver then exceeded 2 mm on 150 lift steps, versus zero in the table. The new solver stayed within both limits for both constructions. The same probe crossed the ankle sideways at all seven headings with the input knee **fixed**. Maximum travel was 0.120455 mm and maximum ankle error was 0.00033722 mm. These extra sweeps are outside the table counts.

### Local checks

Cargo used one build job and one test thread, an empty `RUSTC_WRAPPER` and no dev or test debug information. An earlier locomotion run was stopped to rename a test closure that the map generator mistook for a camera call. All checks below ran on the revised commit. The filters overlap.

| Command | Passed | Failed | Ignored |
|---|---:|---:|---:|
| `cargo test -p elnath_client ik` | 42 | 0 | 0 |
| `cargo test -p elnath_client locomotion` | 108 | 0 | 0 |

The near-straight knee moved 0.000748 mm and the oblique lift moved 1.306161 mm. Composed corrections reached 53.046867° at the hip and 90° at the knee. Maximum stair stance error was 0.000507 mm ascending and 0.000477 mm descending.

`cargo fmt --all -- --check`, `cargo clippy -p elnath_client --all-targets -- -D warnings`, `python -I -B tools/generate_architecture_map.py --check`, `python -I -B tools/audit_privacy.py`, `python -I -B tools/audit_provenance.py` and `git diff --check` exited 0. No full client suite, GPU capture or human playtest for this follow-up.

| Standard output | SHA-256 |
|---|---|
| IK | `d180922f16bb7595003639605ed9c4cdd76a3b3b679264f7bca84f7103930234` |
| Locomotion | `6cd805c09843a1a7fdec3252afcd0b02bddd3994728a4de60d8fbee1a47bbba4` |
| Paired sweep probe | `7654da25c825d588dc25828d6c0fbc63fb3f6850a633132933a2f6d05649821e` |
| Supplemental probe | `16574a88b98e8586b68ae93ac8f9e05a29122952c612347839497aed8de19380` |

## Review fixes on `2c9d5369a28e10ee1c8fa995c0a988ecad622897`

The reviewed head was `cda3b7eb8d10b928930aad9970850bb856a3150e`. The figures in this section cover the follow-up. The original integration results below are retained against their own commit.

### Knee continuity

`locomotion::pose` → `leg_turns` → `compensate_pelvis_drop` now eases from projected forward to the transported bend with a cubic smoothstep over thigh-to-leg angle sines 0.001 through 0.010. Reflecting the backward component first prevents cancellation. A pole-only trial still jumped 108.30 mm when a backward knee straightened. Matching the unstable hinge could exceed the hip turn limit. The compensation pass now uses the shortest hip arc. Planted legs and arms still match the hinge.

In the first completed focused run, 143 tests passed and the existing partial-release check measured 90.00001° at the knee. Constructing capped turns directly from the shortest axis and limit instead of interpolating by a rounded fraction restored the 90° limit without relaxing the test.

With identity corrections, hip at the origin, +Z forward and 64 mm lift, the ankle started at (0, −700.8, −204.4) mm. The knee moved from (0.3, −341.8132, −99.4976) to (0.3, −341.816, −99.488) mm. The new test failed against the reviewed code at **138.00581 mm** of solved knee travel. It passed at **0.000747666 mm** after the fix. Ankle errors were 0.000066640 and 0.000084294 mm. Limits are 2 mm travel and 0.1 mm ankle error.

A second test swept −4 to +4 mm in 0.01 mm steps on each axis below, including straight and both blend boundaries. Across 2,403 poses the largest step was 1.398907 mm. The prior oblique lift test still passed at 1.306161 mm travel.

| Knee offset direction | Max travel (mm) | Max ankle error (mm) |
|---|---:|---:|
| Lateral | 1.398907 | 0.00024039 |
| Forward | 0.000389 | 0.00024979 |
| Oblique (0.6, 0, 0.8) | 0.466299 | 0.00024756 |

### Warmed tea holds

A temporary test compiled the base `Arm` and its `hold` implementation verbatim from `a3c699892059f8d1a618b045c48b0a0029797896` alongside the revised implementation in the same unoptimized client test binary. Both used the 1× `tea` fixtures for Yura and Aster (traveler). One sample solved left saucer and right cup, cycling the lift through 0, 0.02, …, 1. Inputs and results passed through `black_box`. Each implementation warmed up for 5,100 samples per rig. Twelve paired batches of 51,000 samples alternated which version ran first. The table gives median elapsed time per two-hand pose using `Instant`, excluding setup, Bevy scheduling, rendering and prop attachment.

| Rig | Base µs | Revised µs | Change µs |
|---|---:|---:|---:|
| Yura | 1.087424 | 3.023396 | +1.935973 |
| Aster | 1.066357 | 2.584880 | +1.518524 |

<details>
<summary>Reproduce the paired tea timings</summary>

The original temporary module was not committed. This reproduction uses the same fixtures, sample counts and pairing. In a clean checkout of `2c9d5369a28e10ee1c8fa995c0a988ecad622897`, save the Python below as `reproduce_tea.py` and run `python -I -B reproduce_tea.py` from the repository root with one build job, one test thread, dev and test debug information off and an empty `RUSTC_WRAPPER`. It temporarily adds the base method under a different name to the unchanged `Arm` type and restores the source on exit. The exact test command is

```text
cargo test -p elnath_client --bin elnath_client tea::tests::paired_tea_holds -- --exact --nocapture
```

Each rig prints the base median followed by the revised median in µs. The times vary with host load. The reproduction loop was smoke-tested in an isolated Rust test with both methods and the same fixtures. The table above retains the original run.

```python
from pathlib import Path
import subprocess

path = Path("crates/elnath_client/src/tea.rs")
base = subprocess.check_output(["git", "show",
    "a3c699892059f8d1a618b045c48b0a0029797896:" + path.as_posix()]).decode()
old = base[base.index("impl Arm {"):base.index("\n}", base.index("impl Arm {")) + 2]
test = r"""
#[test]
fn paired_tea_holds() {
    use std::{hint::black_box, time::Instant};
    for (name, fixture) in [("Yura", yura as fn(bool, f32) -> Arm), ("Aster", arm)] {
        let hands = [fixture(false, 1.), fixture(true, 1.)];
        let batch = |version: usize, n: usize| {
            let hold = [Arm::base_hold, Arm::hold][version];
            let start = Instant::now();
            for i in 0..n {
                let lift = black_box((i % 51) as f32 / 50.);
                black_box(hold(black_box(&hands[0]), false, lift).unwrap());
                black_box(hold(black_box(&hands[1]), true, lift).unwrap());
            }
            start.elapsed().as_secs_f64() * 1e6 / n as f64
        };
        let mut times = [[0.; 12]; 2];
        for v in 0..2 { batch(v, 5100); }
        for i in 0..12 {
            for v in [i % 2, 1 - i % 2] { times[v][i] = batch(v, 51000); }
        }
        for mut row in times {
            row.sort_by(f64::total_cmp);
            println!("{name} {} us", (row[5] + row[6]) / 2.);
        }
    }
}
"""
original = path.read_bytes()
before, end = original.decode().rsplit("}", 1)
assert not end.strip() and "fn paired_tea_holds" not in before
try:
    path.write_text(before + test + "}\n#[cfg(test)]\n" +
                    old.replace("fn hold(", "fn base_hold(") + "\n", encoding="utf-8")
    subprocess.run("cargo test -p elnath_client --bin elnath_client tea::tests::paired_tea_holds -- --exact --nocapture".split(), check=True)
finally:
    path.write_bytes(original)
```

</details>

The table uses an uninterrupted rerun of the same binary. The CPU guard paused the initial build-and-test command, which measured 0.964205 → 2.641011 µs on Yura and 1.124875 → 2.737957 µs on Aster. Changes are calculated before rounding.

Both rigs took longer with the shared IK solver in this build. These local measurements include host scheduling noise. They do not measure release performance or whole-frame cost.

<details>
<summary>Elapsed milliseconds per batch in trial order</summary>

| Rig and version | 12 batches (ms) |
|---|---|
| Yura base | 57.0386, 76.3418, 66.4117, 52.3009, 52.7552, 54.6006, 55.4468, 62.0974, 55.6610, 54.1644, 55.4704, 52.7374 |
| Yura revised | 156.2901, 218.9440, 152.0963, 149.2057, 151.5845, 160.2198, 158.4439, 159.9188, 140.5039, 148.6201, 157.3539, 146.0324 |
| Aster base | 50.8955, 50.6488, 50.9302, 54.3607, 57.0459, 54.9837, 54.4148, 55.2003, 51.7014, 54.2131, 54.4077, 57.4959 |
| Aster revised | 142.7529, 124.3069, 130.6694, 127.7650, 144.1781, 141.6114, 126.6788, 135.2113, 140.5324, 132.9884, 128.5608, 127.0724 |

</details>

### Follow-up checks

Cargo ran serially with one build job, one test thread, debug info off in dev and test, and an empty `RUSTC_WRAPPER`. Windows PowerShell dropped the empty variable on the first attempt. The focused run was stopped and the Cargo checks repeated with the empty value explicitly passed to child processes. Dependencies and build artifacts were cached.

- `cargo test -p elnath_client -- ik locomotion` passed 144 with 0 failures, 0 ignored and 937 filtered out across four targets.
- `cargo test -p elnath_client --bin elnath_client -- tea::tests walking_out_of_a_wave_hides_both_props_until_the_arm_is_free one_hand_grips_while_the_other_rests_or_waves` passed 12 with 0 failures and 0 ignored. The two greeting tests overlap the 144 above.
- `cargo fmt --all -- --check`, `cargo clippy -p elnath_client --all-targets -- -D warnings`, `python -I -B tools/generate_architecture_map.py --check`, `python -I -B tools/audit_privacy.py` and `git diff --check` all exited 0. The stale map was regenerated before commit.
- The full client suite, workspace Clippy, other audits, GPU capture and human playtest were not repeated for this follow-up.

| Follow-up artifact | SHA-256 |
|---|---|
| Regression before the fix | `554714c93693b87c7f1ce6a607f43f316fac9280897e248b16ede9350f616532` |
| IK and locomotion stdout | `1cea733abd137074621b2a29d82ebb8171cfda3294d8e3e6b6d50045c5ae1426` |
| Client Clippy stderr | `b16800ac7d1a3f5d51d7c15b87e9b7779a2340df878285e9a1b5679503da6d51` |
| Tea and greeting stdout | `65424b4b8278cb6d6a066c9ccfa6ceca47c3540c7534a79c5867ae96faeb4015` |
| Uninterrupted benchmark stdout | `146a7d4dd88d23cefce26a4d12a5741bb2cefbfbebb59acf82b207671219e500` |
| Temporary Rust timing module | `603c66396e74faeeab5d5df6dcbf54955a6b75e8af66a8614d666259fa3494ab` |

## Original integration inputs

| Reviewed slice | Remote tip |
|---|---|
| [Carried props](2026-12-27-client-149b-visible-carried-props.md) | `9f85684bae1bcab2db53f73e6c1344afe5126e7d` |
| [Tea arm IK](2026-12-26-client-149c-tea-arm-ik.md) | `8cbe2e2a934441f8be88771f641131adde4605bc` |
| [Downhill knees and stairs](2026-12-27-client-p1-locomotion-ik-knee-and-stairs.md) | `5e02c97234d2e81df1f3f036d00f12415bfb07cd` |
| [Masonry and lamp culling](2026-12-27-lookdev-p0-masonry-touching-and-lamp-cull.md) | `1b092f230c3430bfc0a0f3c541817c98f03b3c43` |
| [Material-space cloth shear](2026-12-27-client-polymath42-cloth-material-shear.md) | `8e6f68dbd3c995056147373ab8ac2a9f8b5031ad` |

All five tips are ancestors of the tested commit. The tea import conflict retained both the shared IK types and gameplay input ownership. The added and removed lines in `locomotion.rs` match the two contributing diffs, including multiplicity. The rollup regenerated the architecture map and corrected the feature, system, tool and backlog entries.

## Original integration commands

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
