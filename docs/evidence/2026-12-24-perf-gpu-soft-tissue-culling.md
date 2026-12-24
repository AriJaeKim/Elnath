# Soft tissue in the vertex shader, and occlusion culling measured

- Date: 2026-12-24 JST
- Tested commit: `249fab9850622832527d593f2b4b42b98ff8254a`
- Base: `feat/m1-silver-palace-yura-materials` at `f0aa2eb064fb20de4f91412aa862bf266e339aec`, merged with `feat/m1-soft-tissue-garment-coupling` at `4a30c418f16ea45b829a7b2bed21cef122866e87`. The merge is `21cb9a65`.
- Host: Windows 11 Pro 26300, Ryzen 7 7800X3D, RTX 2080 Ti, driver 621.40, Vulkan. Tests ran in debug, timing in release.

The dressed avatar is a local file and is not in the repository. SHA-256 `3381923a2a8c90f5d02f5f3f49885aa7c0ea0e6fdf29444eedfec81b1018628c`.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `cargo clippy --locked -p elnath_client --all-targets -j 2 -- -D warnings` | pass, exit 0 | | |
| `cargo test --locked -p elnath_client -j 2 -- --test-threads=2` | 460 | 0 | 12: 11 need Vulkan and ran below, 1 needs a local audio output and did not run |
| `cargo test --locked -p elnath_client -j 2 --test qa_suite --test render_qa -- --ignored --test-threads=1` | 5 | 0 | 0 |
| `cargo test --locked -p elnath_client -j 2 --test motion_qa -- --ignored --test-threads=1` | 6 | 0 | 0 (2 tests that need no GPU ran above) |

The parent commit `e564539c` failed one of these. `hidden_timing_reads_the_gpu_clock` hit the 300 s limit after 5 of 6 cases, in a debug build on a busy host. This work had raised the cases from 4 to 6. `249fab98` raises the render QA limit to 450 s and changes nothing else in the client.

The runs below used release builds made before the commit. The "after" build has the sources of `e564539c`, so it differs from the tested commit only in that time limit. They were not repeated on `249fab98`.

| Command | Result |
|---|---|
| `--render-qa <dir> --render-qa-part timing --avatar <avatar>`, before, 5 runs | 4 passed. 1 failed the 16.6 ms limit: Night with prepass, p95 28.72 ms, while other programs used the host |
| Same, after, 3 runs | 3 passed |
| `--render-qa <dir> --render-qa-part fit --avatar <avatar>`, before | failed, 14 "unstable control" errors |
| Same, after | pass, exit 0 |
| `--qa-suite <dir>`, before and after | pass, exit 0, 20 shots each |

## Timing

Release, 1920×1080, dressed avatar standing in the plaza, 300 frames per case. The prepass is off, as in play. Each cell is the median of the runs, with the lowest and highest run in brackets. "Before" is the merge above plus counters.

| Per frame | Case | Before (5 runs) | After (3 runs) | Ratio of medians |
|---|---|---|---|---|
| Soft tissue CPU, p50 µs | Midday | 134.9 (128.7–138.5) | 7.3 (7.0–9.4) | 18× |
| | Night Rain | 141.1 (135.6–143.5) | 10.1 (7.9–11.0) | 14× |
| Mesh preparation in the render world, p50 ms | Midday | 10.94 (10.81–11.21) | 0.105 (0.104–0.147) | 104× |
| | Night Rain | 11.14 (10.86–11.20) | 0.173 (0.139–0.199) | 64× |
| Bytes written by soft tissue, mean | Midday | 4,072,371 | 100 | 40,500× |
| Whole frame, p50 ms | Midday | 28.1 (27.6–31.5) | 20.8 (13.7–22.7) | 1.3× |
| | Night Rain | 33.1 (30.5–33.8) | 21.2 (17.6–26.2) | 1.6× |
| GPU, p50 ms | Midday | 7.97 (7.41–8.67) | 7.17 (7.01–7.22) | 1.1× |
| | Night Rain | 8.82 (8.40–10.10) | 8.75 (8.71–8.81) | none shown |
| GPU, p95 ms | Midday | 8.59 (8.36–9.06) | 7.44 (7.39–7.46) | 1.2× |
| | Night Rain | 10.45 (9.76–12.81) | 9.17 (8.91–13.32) | 1.1×, ranges overlap |

**Soft tissue is not 100× faster on the CPU.** The vertex loop is gone. The 9 springs and the pose work behind them still run there.

**Read the GPU gain with care.** The median GPU clock was 1,680 to 1,830 MHz before and 1,995 to 2,010 MHz after, in the runs that logged it. That accounts for some or all of it.

### Uploads

The renderer sent far more than soft tissue wrote. `avatar::normalize_skins` rewrote every skinned mesh of a custom avatar on each frame, because rounded weights rarely sum to exactly 1. This bug is also on `main`.

| Per frame | Before | After |
|---|---|---|
| Meshes uploaded | 41 | 0 |
| Mesh bytes uploaded | 19.74 MB | 0 |
| Soft tissue buffer | none | 100 bytes mean, 144 at most |

The "before" row comes from a temporary probe on the CPU path of this branch, not from the timing runs. The bundled avatar did not have the loop.

## Fidelity

| Check | Result | Limit |
|---|---|---|
| Baked weights against the CPU solver, unit test | 0.000345 mm | 0.05 mm |
| Shader against CPU path, face, regions at their limits | 8 of 704,268 avatar pixels changed visibly, 0 holes | 1 per 1,000 |
| Shader against CPU path, body | 0 of 82,823 changed visibly, 0 holes | 1 per 1,000 |
| Shader path with and without the prepass, face and body | 0 pixels differ | 1 per 1,000 |
| 20 suite shots, before and after | at most 12 pixels per shot differ by more than 2 of 255, at most 128 differ at all | none set |
| Replay digest of the suite, before and after | equal, `6f4733141399b27506ee2102750ae55bd2f31baee4992e31e86b96f378f0cb7b` | equal |

The suite shots are therefore not bit-identical. The pixels are on the ponytail root of one distant resident, where hair surfaces share a plane and draw order picks the winner. The new bind group slot changes that order.

## Occlusion culling and visibility ranges

Neither is enabled.

Bevy's `OcclusionCulling` needs a depth prepass, which the play camera does not use. GPU p50 in ms, after, 3 runs:

| Case | No prepass (play) | Prepass | Prepass and culling |
|---|---|---|---|
| Midday | 7.01–7.22 | 7.82–8.06 | 8.72–8.78 |
| Night Rain | 8.71–8.81 | 7.73–8.41 | 8.31–10.16 |

Culling cost more than the prepass alone in every run. It cut vertex shader work in the opaque pass by 2% at Midday and 5 to 6% at Night. It lost no geometry: at most 6 pixels per direction changed visibly, against a limit of 20.

The prepass alone was faster at Night in all 3 runs, by 0.3 to 1.1 ms, and slower at Midday. This change does not act on that.

No `VisibilityRange` was added. The region is 128 m square and props are at most 124 m away. A 2.8 m lamp at 68 m is still about 43 pixels tall at 1080p, with about 77% haze, so cutting it at 55 to 65 m would pop. There are 24 prop entities in 4 batches. The existing ranges for trees (40 m) and facades (30 m) stay.

## Callers checked

- `secondary::soft_tissue`: avatar bind and the per-frame update. Exercised by unit tests, `render_qa` fit and timing on the dressed avatar, and `motion_qa` on the bundled avatar. A part on a material other than `Silk` keeps the CPU path, checked by a unit test.
- `silk.wesl` vertex entry points for main, prepass and shadow. Main and prepass are compared pixel by pixel in `fit`. The shadow pass is drawn there, but no check isolates it.
- `avatar::normalize_skins`: every custom avatar. A unit test checks that a second pass changes nothing. It fails without the fix.
- `smoke::Capture::check`: motion QA keeps 300 s.

## Limitations

- All GPU runs were hidden. Nobody has played it or reviewed the motion by eye.
- Timing covers one standing avatar. Sprinting, several custom avatars and other GPUs were not timed.
- Other programs were running during most timing runs. Frame times vary most.
- The dressed avatar did not run `--motion-qa` on this commit.
- One early release build and fit run started at 92.7% RAM, over the 85% start limit. Later heavy runs waited for the limit.
