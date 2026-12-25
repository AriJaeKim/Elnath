# Wave P3-E (Client Polish): Deterministic +-0.6 EV Exposure Adaptation & 128-Slot Ring-Buffered Trails

- Date: 2026-12-25 JST
- Tested commit: `3292eff28e8db3cd1443d67340cad3352dbcfcf0` (`exposure.rs` review fixes)
- Initial implementation commit: `2d373e4c0b4c911bf95f83e5c4f8adb79eda1c13` (`trails.rs` and `main.rs` are unchanged since)
- Base: `origin/main` at `e24e76e84a66bbf57a3dfb79e1ca1d6c5cc0c826`
- Host: Windows x86_64, CPU-only debug test profile (`CARGO_BUILD_JOBS=4`, `--test-threads=4`)

## Summary of Changes

1. **Deterministic `±0.6 EV` Exposure Adaptation (`crates/elnath_client/src/exposure.rs`):**
   - Added `Copy` `ExposureRig` (`size_of::<ExposureRig>() <= 32`, verified 16 bytes) anchored at `BASE_EV100 = 9.7` with a hard clamp to `[9.1, 10.3]`, held as `f32` literals.
   - Implemented deterministic `target_ev100(TimeOfDay, Weather, shelter_factor)` rejecting blind screen-histogram auto-exposure, plus asymmetric exponential adaptation (`TAU_BRIGHT_S = 0.45`, `TAU_DARK_S = 1.40`) with instant 1-tick snapping when `reduce_motion == true` and strict finiteness across `dt <= 0`, `NaN`, `±Inf`, and extreme finite spikes.
   - Added pre-lamplight Purkinje mesopic shift `purkinje_tint(ev100, shelter)` preserving `MIN_FACE_CONTRAST >= 1.5` on the four tested lit/shadow face pairs and chroma-preserving `paper_emissive_soft_cap(emissive)` bounded cleanly at `<= 3.2`.
2. **128-Slot Ring-Buffered Trails (`crates/elnath_client/src/trails.rs`):**
   - Added fixed-capacity inline `TrailPool` (`MAX_TRAIL_SLOTS = 128`, `[Option<TrailMark>; 128]`) with deterministic FIFO ring wraparound and zero runtime heap allocations across `record_step`, `record_dodge_skid`, `advance_weather_erasure`, and `iter_fifo`.
   - Added surface-coupled foot-plants (`DryCobble`, `WetCobble`, `Mud`, `Snow`, `Plaster`) with 5-step wet-cobble carry-over (`WET_CARRYOVER_STEPS = 5`) decaying cleanly onto dry cobble and plaster, dodge skid marks (`TrailKind::DodgeSkid`), lazy weather erasure (`ERASURE_CLEAR_S = 30.0`, `ERASURE_BREEZE_S = 26.0`, `ERASURE_RAIN_S = 20.0`, `ERASURE_STORM_S = 8.0`), and non-finite input rejection.
3. **Module registration (`crates/elnath_client/src/main.rs`):**
   - Added `mod exposure;` and `mod trails;` only.

## Blind-review fixes

1. **P2, EV100 floor:** `9.7_f32 - 0.6_f32` is about `9.0999994`, below `9.1_f32`. `MIN_EV100` and `MAX_EV100` are now the literals `9.1` and `10.3`. `ev100_rails_hold_exact_documented_literals` asserts exact `>= 9.1_f32` and `<= 10.3_f32` on the constants, `target_ev100`, `snap` and `advance`, with no tolerance.
2. **P2, face contrast:** lit `(0.63, 0.32, 0.22)` against shadow `(0.30, 0.22, 0.20)` fell from `1.5012` untinted to `1.4875` at full tint. The full-weight tint changed from `(0.92, 1.01, 1.13)` to `(0.998, 1.0, 1.04)`, which gives about `1.5001`. The tint is a linear blend, so this pair's ratio is monotone in weight and full weight is its minimum. `purkinje_tint_keeps_low_contrast_face_pair_above_floor` sweeps 121 EV100 steps by 41 shelter steps, plus out-of-range and non-finite shelter values.

The visible cost is a weaker cool shift: the full-weight blue/red ratio drops from about `1.228` to `1.042`. This pair starts only `0.0012` above the floor, so it leaves little room for tint.

## Commands

The `trails` test row was run at the initial implementation commit and was not re-run for this fix. All other rows are for the tested commit.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client exposure -- --test-threads=4` | 11 (10 in `exposure::tests`, 1 in `look::tests`) | 0 | 0 (704 filtered out) |
| `cargo test --locked -p elnath_client --bin elnath_client trails -- --test-threads=4` | 6 (all in `trails::tests`) | 0 | 0 (707 filtered out) |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_client/src/exposure.rs` | pass (exit 0, 1 runtime file scanned, 0 findings) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

## Callers checked

- `crates/elnath_client/src/main.rs`: declares `mod exposure;` and `mod trails;` (verified via `cargo clippy --locked -p elnath_client --all-targets -- -D warnings`).
- `exposure::{ExposureRig, target_ev100, purkinje_tint, face_contrast_ratio, paper_emissive_soft_cap, paper_emissive_rgba}`: exercised by all 10 unit tests in `exposure::tests`, including zero-allocation verification via `crate::heap::allocs`.
- `trails::{TrailPool, TrailKind, TrailSurface, erasure_lifetime_s}`: exercised by all 6 unit tests in `trails::tests`, including 128-slot FIFO wraparound, 5-step wet carry-over decay, weather erasure ordering, dodge skids, NaN/Inf rejection, and zero-allocation verification via `crate::heap::allocs`.
- Runtime camera/lantern/locomotion callers are not wired in this slice (deferred to the client rollup to preserve strict disjoint file ownership).

## Limitations

- The `1.5` contrast floor is verified for the four tested face pairs, not for arbitrary colors. A pair closer to `1.5` untinted could still fall below it.
- CPU-only unit verification; no hidden Vulkan GPU capture run and no human playtest were executed in this slice.
- Runtime system wiring (`main.rs`, `atmosphere.rs`, `locomotion.rs`) and shared documentation updates (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) are intentionally deferred to the client rollup.
