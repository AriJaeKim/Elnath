# Truncate inward interlayer cloth travel between iterations

- Date: 2026-12-31 JST
- Tested commit: fb4a61d5385a74f403ec32913da4789f7e5ad1fc
- Base: main at 9c9c9c473b22ae84c3c4f899552616c581a7553c
- Host: Windows 11 Home 10.0.26300, i7-11370H, rustc 1.100.1. CPU only. Debug tests, and `opt-level=3` test builds for the figures below.

The cargo commands ran on `bc36b637e51e3fc376dc01f864cec25c5e72cc5e`. The tested commit is that one amended in `docs/BACKLOG.md`, `docs/FEATURE_CATALOG.md` and `docs/SYSTEMS.md` only. The Python checks and the format check were run again after the amend. All cargo commands used `CARGO_BUILD_JOBS=2` and `CARGO_INCREMENTAL=0`.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --bin elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client secondary:: -- --test-threads=2` | 268 | 0 | 4 ignored; 1259 filtered out |
| `cargo test --locked -p elnath_client --bin elnath_client --config "profile.test.package.elnath_client.debug=0" --config "profile.test.package.elnath_client.opt-level=3" secondary::cloth::tests::swept_ -- --test-threads=1 --nocapture` (3 runs) | 5 per run | 0 | 0; 1526 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (0 findings) | 0 | 0 |

## Before and after

"Off" is the same build with truncation switched off by a test flag. Its counts match the [pin-lag bound run](2026-12-31-cloth-pin-lag-bound.md). Each trace is 240 steps. All three runs gave the same counts.

| Off → on | Walk | Knee lift | Arm run | Arm dodge |
|---|---|---|---|---|
| Crossings without any swept pass | 0 | 40 | 7,010 | 8,877 |
| Crossings left (ceiling) | 0 → 0 (0) | 0 → 0 (0) | 5 → 8 (12) | 27 → 1 (35) |
| Put-backs, free + pins | 0 → 0 | 8 → 0 (-100%) | 1,091 → 1,070 (-1.9%) | 3,667 → 3,176 (-13.4%) |
| CCD calls per step | 0.0 → 0.0 | 7.8 → 1.5 | 277.6 → 390.7 | 330.0 → 516.8 |
| Max pin lag, mm | 0 → 0 | 0 → 0 | 50.0 → 50.0 | 50.0 → 50.0 |
| Longest pin hold, substeps | 0 → 0 | 0 → 0 | 8 → 8 | 8 → 8 |
| Largest pin return, mm | 0 → 0 | 0 → 0 | 59.2 → 80.2 | 50.0 → 50.0 |
| Peak in-plane edge strain, length over rest | 1.0070 → 1.0070 | 1.0768 → 1.0767 | 1.3059 → 1.2923 | 1.2151 → 1.2153 |
| Clips | 0 | 327 | 3,821 | 9,565 |
| Iterations abandoned to the swept pass | 0 | 0 | 170 | 224 |

## Time per 60 Hz display frame

A frame is two 120 Hz steps. The p95 pools five unaudited runs of each variant, alternating off and on.

| Added p95, ms (off → on) | Run 1 | Run 2 | Run 3 |
|---|---|---|---|
| Walk | -0.039 (2.974 → 2.935) | -0.009 (3.059 → 3.050) | 0.029 (3.090 → 3.119) |
| Knee lift | -0.416 (6.222 → 5.805) | -0.554 (6.311 → 5.757) | 0.178 (5.786 → 5.963) |
| Arm run | 2.026 (17.262 → 19.289) | 1.834 (17.968 → 19.802) | 1.073 (17.473 → 18.545) |
| Arm dodge | 1.558 (11.006 → 12.564) | 1.370 (11.221 → 12.591) | 1.344 (10.671 → 12.015) |

The truncation pass itself took 103.6 to 109.7 µs per step on arm run and 195.1 to 207.9 µs on arm dodge. CCD calls in the swept pass also rose on both.

## Callers checked

`Cloth::substep` is the only caller of `Cloth::truncate_layers`. The moving-layer and sleeve, jacket and scarf fixtures drive it through `Cloth::step`. The `truncate` unit tests call it directly and cover sliding, closing without crossing, moving pins, a moving inner face, an edge crossing, 64 and 65 pairs, a collapsed face, non-finite values and a stale cache. The two no-allocation tests of the solver pass.

## Limitations

- The target of 25% fewer put-backs is missed on arm run and arm dodge.
- The target of at most 0.5 ms added p95 per frame is missed on both arm traces.
- Arm run ends with 8 crossings against 5 with truncation off, and its largest pin return grows from 59.2 to 80.2 mm.
- The results depend strongly on the trigger and pass count. Clipping any excess inside the clearance left 18 arm-run crossings, over the ceiling of 12, so only nodes that crossed are clipped.
- "Near" is read as a feature that started within 2 cm of the face, and the 64-pair cap counts pairs that need clipping.
- Iterations with more than 64 such pairs get no truncation.
- No GPU run, dressed rig or human playtest. No shipped rig has a cloth sidecar.
