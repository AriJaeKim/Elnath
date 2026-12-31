# Causal turn banking and curved support bearing from Ajian Motion 6.4.0

- Date: 2026-12-31 JST
- Commit 1: 290b5f8f25135c1fb829407618063b5f918c4b25 (rebased onto `5dd3e02c` from tested commit `450a7d03e74fab975e4619fac37deeb1f374608b` with regenerated `docs/ARCHITECTURE_MAP.md`; `00135c3a..5dd3e02c` changed Rust source only in `elnath_worldgen` and `garden.rs` alongside documentation updates, so `ajian_turn.rs`, `locomotion.rs`, `gait_continuity.rs`, and `NOTICE` are bit-identical to `450a7d03`)
- Tested commit (Cargo/clippy/fmt, 1,542 `elnath_client` tests at `450a7d03`; `5dd3e02c` adds 4 unrelated `garden.rs` tests for 1,546 total by source count, with no Cargo rerun at this base): 450a7d03e74fab975e4619fac37deeb1f374608b
- Base: main at 5dd3e02c8d9e09e82e568f36665f985c06fc3b65
- Host: Windows 11, CPU only, debug profile, `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`. No GPU run.

## Commands

| Command | Passed | Failed | Skipped | Filtered out |
|---|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 | n/a |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 | n/a |
| `cargo test -p elnath_client --bin elnath_client ajian_ -- --test-threads=2` | 40 | 0 | 1, the ignored `profile_sampling` release timing profile | 1501 |
| `cargo test -p elnath_client --bin elnath_client locomotion:: -- --test-threads=2` | 140 | 0 | 0 | 1402 |
| `cargo test -p elnath_client --bin elnath_client gait_continuity:: -- --test-threads=2` | 46, also counted in `locomotion::` | 0 | 0 | 1496 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 | n/a |
| `python -I -B tools/audit_privacy.py` | pass, exit 0, 0 findings | 0 | 0 | n/a |

The test commands were run with `--nocapture` for the numbers below.

## Measured

Both rigs, on the posed skeleton.

- **Render rate.** 30 and 120 Hz against 60 Hz over an S-curve with a stop: hip and head heading differ by 0.0000 degrees, shoe heading by at most 0.0007 degrees, bank by 0.000000 rad. Footfalls are 7 and 7 at every rate, with the same stride phase.
- **Steady turn** at 1.55 m/s and 1 rad/s, against a straight walk: hips 0.046 rad, head 0.228 rad and bank 0.109 rad into the turn, trunk lean 0.110. Left and right mirror within 0.0003 rad.
- **Curved support.** A loaded heel or toe, from touch to lift, strays at most 0.04 mm (Aster) and 0.05 mm (Yura) on a left curve, a right curve and an S-curve at 1.2 rad/s. 26 heel and toe contacts per path. With the bearing switched off during development, the flat-sole form of this test measured 54.1 mm.
- **Straight walk slide**, unchanged test: Aster 0.20, Yura 0.36, Yura on 15 degrees 1.03 mm/m, under the 5 mm/m limit.

The existing curb, slope, pivot, teleport and allocation tests passed unchanged.

## Gates

- **Performance.** The steering state is `Copy`. `steady_gait_ik_pinning_and_pivot_never_allocate` passed, including a 180 degree turn. Each actor adds two `foot_path` samples and a few exponentials per tick. No timing was measured.
- **Coding practices.** One new module, no new dependency. Simulation, journal, replay, RNG and saves are untouched.

## Callers checked

`secondary::solo` and `replicated` reach `Gait::advance` through `Response::sample`. It calls `Steering::advance` and `Gait::hold_bearings`. `locomotion::pose` reads `leads`, `foot_yaw` and `bank`. The posed tests call `Gait::advance` and `pose` on the Aster and Yura test rigs. No test here drives the network path.

## Limitations

- No GPU run and no human playtest, so how the lean, leads and feet look is unreviewed.
- Curved walking was posed on flat ground only. Slopes and curbs are covered by the straight-line tests.
- Curved support was measured at a walk. The bearing fade from 3.15 to 4.15 m/s is covered by unit tests only.
- A steady turn now banks far more than before: about 0.11 rad at a walk and 1 rad/s, where the old formula gave about 0.01.
- A lifted foot can give back up to 0.6 rad over 80 ms, which is quick.
- The existing reversal pivot still adds its own roll, which leans the opposite way to the steering bank.
- This is a causal adaptation. It does not preview the future heading or use upstream's fitted parameters, so it does not reproduce 6.4.0 output.
