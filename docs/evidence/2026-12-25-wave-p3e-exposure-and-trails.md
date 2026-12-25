# Wave P3-E (Client Polish): Deterministic +-0.6 EV Exposure Adaptation & 128-Slot Ring-Buffered Trails

- Date: 2026-12-25 JST
- Tested commit: `2d373e4c0b4c911bf95f83e5c4f8adb79eda1c13`
- Base: `origin/main` at `e24e76e84a66bbf57a3dfb79e1ca1d6c5cc0c826`
- Host: Windows x86_64, CPU-only debug test profile (`CARGO_BUILD_JOBS=4`, `--test-threads=4`)

## Summary of Changes

1. **Deterministic `±0.6 EV` Exposure Adaptation (`crates/elnath_client/src/exposure.rs`):**
   - Added `Copy` `ExposureRig` (`size_of::<ExposureRig>() <= 32`, verified 16 bytes) anchored at `BASE_EV100 = 9.7` with a hard clamp to `[9.1, 10.3]`.
   - Implemented deterministic `target_ev100(TimeOfDay, Weather, shelter_factor)` rejecting blind screen-histogram auto-exposure, plus asymmetric exponential adaptation (`TAU_BRIGHT_S = 0.45`, `TAU_DARK_S = 1.40`) with instant 1-tick snapping when `reduce_motion == true` and strict finiteness across `dt <= 0`, `NaN`, `±Inf`, and extreme finite spikes.
   - Added pre-lamplight Purkinje mesopic shift `purkinje_tint(ev100, shelter)` preserving `MIN_FACE_CONTRAST >= 1.5` and chroma-preserving `paper_emissive_soft_cap(emissive)` bounded cleanly at `<= 3.2`.
2. **128-Slot Ring-Buffered Trails (`crates/elnath_client/src/trails.rs`):**
   - Added fixed-capacity inline `TrailPool` (`MAX_TRAIL_SLOTS = 128`, `[Option<TrailMark>; 128]`) with deterministic FIFO ring wraparound and zero runtime heap allocations across `record_step`, `record_dodge_skid`, `advance_weather_erasure`, and `iter_fifo`.
   - Added surface-coupled foot-plants (`DryCobble`, `WetCobble`, `Mud`, `Snow`, `Plaster`) with 5-step wet-cobble carry-over (`WET_CARRYOVER_STEPS = 5`) decaying cleanly onto dry cobble and plaster, dodge skid marks (`TrailKind::DodgeSkid`), lazy weather erasure (`ERASURE_CLEAR_S = 30.0`, `ERASURE_BREEZE_S = 26.0`, `ERASURE_RAIN_S = 20.0`, `ERASURE_STORM_S = 8.0`), and non-finite input rejection.
3. **Module registration (`crates/elnath_client/src/main.rs`):**
   - Added `mod exposure;` and `mod trails;` only.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client exposure -- --test-threads=4` | 9 (8 in `exposure::tests`, 1 in `look::tests`) | 0 | 0 (704 filtered out) |
| `cargo test --locked -p elnath_client --bin elnath_client trails -- --test-threads=4` | 6 (all in `trails::tests`) | 0 | 0 (707 filtered out) |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_client/src/exposure.rs crates/elnath_client/src/trails.rs` | pass (exit 0, 2 runtime files scanned, 0 findings) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

## Callers checked

- `crates/elnath_client/src/main.rs`: declares `mod exposure;` and `mod trails;` (verified via `cargo clippy --locked -p elnath_client --all-targets -- -D warnings`).
- `exposure::{ExposureRig, target_ev100, purkinje_tint, face_contrast_ratio, paper_emissive_soft_cap, paper_emissive_rgba}`: exercised by all 8 unit tests in `exposure::tests`, including zero-allocation verification via `crate::heap::allocs`.
- `trails::{TrailPool, TrailKind, TrailSurface, erasure_lifetime_s}`: exercised by all 6 unit tests in `trails::tests`, including 128-slot FIFO wraparound, 5-step wet carry-over decay, weather erasure ordering, dodge skids, NaN/Inf rejection, and zero-allocation verification via `crate::heap::allocs`.
- Runtime camera/lantern/locomotion callers are not wired in this slice (deferred to the client rollup to preserve strict disjoint file ownership).

## Limitations

- CPU-only unit verification; no hidden Vulkan GPU capture run and no human playtest were executed in this slice.
- Runtime system wiring (`main.rs`, `atmosphere.rs`, `locomotion.rs`) and shared documentation updates (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) are intentionally deferred to the client rollup.
