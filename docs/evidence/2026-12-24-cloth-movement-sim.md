# Sleeve ordering, spring-chain sleep and distance hold

- Date: 2026-12-25 JST (the slice started on 2026-12-24)
- Tested commit: 3c4fcd3f06d4a0adb8d55c0af64457a555d8ec88
- Base: main at 436fc0ecb4ec44ce3a887d5b32eca71f45c82a02
- Host: Windows 11 Pro 26300, Ryzen 7 7800X3D, 31.1 GiB RAM, RTX 2080 Ti (driver 621.40, Vulkan). Debug builds, except the release benchmarks.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass, exit 0 | - | - |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | - | - |
| `RUST_TEST_THREADS=8 cargo test -p elnath_client` | 462 | 0 | 17 ignored: 14 hidden GPU tests, 2 release benchmarks, 1 audio device test |
| `cargo test -p elnath_client --test motion_qa -- --ignored --nocapture --test-threads=1` | 8 | 0 | 2 filtered out, run in the row above. Took 1,235 s |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | - | - |
| `python -I -B tools/audit_provenance.py` | pass, no errors | - | - |
| `git diff --check origin/main..HEAD` | pass, exit 0 | - | - |
| Release test binary with `--ignored cost --test-threads=1`, 3 rounds alternating with the base | 2 per round | 0 | - |

The CPU suite ran beside the GPU suite. The six ignored `qa_suite` and `render_qa` GPU tests were not run.

## Benchmarks

Stock springs on Yura's 23 chains and 87 joints, headless, in µs per frame. The base ran with the same benchmark added to it.

| Case | Base | This commit | Saved (mean) | Allocations per frame |
|---|---|---|---|---|
| At rest, all chains asleep | 16.07 / 15.85 / 14.68 | 3.47 / 2.84 / 3.09 | 80% | 0 → 0 |
| In motion, all awake | 15.07 / 16.40 / 14.78 | 15.00 / 13.84 / 14.53 | 6%, within noise | 0 → 0 |
| Beyond 11 m, all held | 15.39 / 15.97 / 14.83 | 2.68 / 2.44 / 3.22 | 82% | 0 → 0 |

Procedural cloth panels, all four layers, 288 nodes and 462 faces.

| Case | Base | This commit | Allocations |
|---|---|---|---|
| One 120 Hz step in motion, µs | 854 / 667 / 684 | 383 / 300 / 325 | 28.2 → 0 |
| One step asleep, µs | 0.10 / 0.11 / 0.08 | 0.12 / 0.07 / 0.11 | 0 → 0 |
| Display fit in motion, µs per frame | 63 / 45 / 46 | 55 / 42 / 46 | 5 → 0 |

The host's speed varies by about 1.3 times between runs. The 0.35 ms target for one moving cloth step held in two of three rounds. The slow round took 0.383 ms. A 60 Hz frame runs two steps, about 0.6 to 0.77 ms. The spring chains stay under 0.02 ms per frame.

The new cloth step does the ordering of a fourth layer and still costs about half. Its shortcuts skip only work that cannot change the result. A bitwise digest of nine 2 s sweeps was the same with and without them. That digest test was a local check and is not in the repository.

## Layer order

Sleeve faces crossing an inner panel, summed over each sweep.

| Sweep | Unordered | Ordered |
|---|---|---|
| Arm swing | 14,050 | 0 |
| Run | 7,220 | 0 |
| Overhead jump | 1,981 | 0 |
| Dodge | 12,675 | 0 |

The smallest gap to the body capsules stayed at 2.25 mm or more.

## Yura under XPBD

`hidden_xpbd_preserves_yura_lengths_and_replay` passes on the untouched base and on this commit, as do the Aster XPBD test and both stock tests. The `controlled GPU probe penetration` failure did not reproduce on either. That check runs only on an avatar with a `.secondary.json` sidecar. The failure recorded in the feature catalog came from a local dressed avatar that is not in the repository. No probe geometry or limit was changed.

## Callers checked

- `secondary::load` and `secondary::restore` run for every stock chain on the player, residents and overlays. Headless Yura tests cover sleep, wake on the same tick from motion and wind, joint edits, hold, return and capture mode. `sleep_and_hold_replay_bit_for_bit` covers replay.
- `cloth::Cloth::step` and `prepare_display`, called from `secondary::render`, are covered by the sweep, sleep, hold and allocation tests.
- `kawaii` limits used by `spring::solve` are covered by the unit tests and the Yura and Aster XPBD GPU runs.
- The simulation, network and save code is unchanged.

## Limitations

- The GPU runs were hidden. Nobody has played this or reviewed the motion.
- The panels need a cloth sidecar, and neither shipped avatar has one. Sleeve order and panel cost come from solver tests only.
- The player's `--secondary xpbd` chains do not sleep or hold. That solver is in `spring.rs`, outside this slice.
- Idle breathing and ordinary wind keep most near chains awake. The rest figures are for a still avatar in calm air. The share of chains asleep in normal play is unknown.
- A held chain follows its rest pose, so a raised thigh can enter a held skirt chain beyond 10 m.
- Allocation counts cover the solver calls and spring systems. Bevy still copies changed meshes for rendering.
- The dressed-avatar probe failure is still open.
