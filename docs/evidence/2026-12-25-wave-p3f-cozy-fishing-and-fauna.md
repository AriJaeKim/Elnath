# Wave P3-F (Cozy Sim Foundations): 60 Hz Integer Fishing & 16 B Zero-Guilt Companion Fauna

- Date: 2026-12-25 JST
- Tested commit: bee6e662cb4247d034f86b3d7924150090af9043
- Base: origin/main at e24e76e84a66bbf57a3dfb79e1ca1d6c5cc0c826
- Host: Windows x86_64, CPU debug (`CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_sim --lib fishing -- --test-threads=4` | 8 | 0 | 0 (227 filtered out) |
| `cargo test --locked -p elnath_sim --lib fauna -- --test-threads=4` | 9 | 0 | 0 (226 filtered out) |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_sim/src/fishing.rs crates/elnath_sim/src/fauna.rs` | pass (exit 0; 0 findings across 2 runtime files) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

## Callers checked

- `crates/elnath_sim/src/fishing.rs` (`FishingSession`, `FishingPhase`, `AccessibilityMode`, `FishSpecies`, `FishProfile`, `FishingInput`, `FishingTickOutcome`, `FishingError`, `select_species`, `deterministic_bite_wait_ticks`): new pure-integer `60 Hz` leaf module exposed via `pub mod fishing;` in `crates/elnath_sim/src/lib.rs`. No runtime `Simulation` or client callers wired yet (kept disjoint for parallel wave rollup). Exercised by 6 unit tests and 2 `proptest!` suites proving: `Copy` + zero heap allocations per `60 Hz` tick under the counting test allocator; soft-slip drag clutch engages smoothly without ever snapping the line (`tension_bp <= DRAG_CLUTCH_CEILING_BP < 10_000`) while tiring fish to a clean `Landed` finish; `AccessibilityMode::TOGGLE_HOLD` provides `180`-tick (`3_000 ms`, `>= 60` ticks) generous bite windows and unconditional `<= 15 APM` one-handed parity across all weathers and seeds; missed nibbles peacefully return to `Cast` and voluntary `release` transitions cleanly to `Released`; deterministic seeded species selection covers all 6 species; and `#[serde(try_from = "RawFishingSession", into = "RawFishingSession")]` + `#[serde(deny_unknown_fields)]` roundtrips every reachable state while rejecting unknown fields, out-of-range basis points/distances/timers, and cross-field phase invariant violations.
- `crates/elnath_sim/src/fauna.rs` (`CompanionBond`, `CompanionSpecies`, `BondTier`, `CompanionInteraction`, `InteractionOutcome`, `FaunaError`, `BioindicatorCue`, `deterministic_species`, `bioindicator_cue`, `bioindicator_cue_at`): new pure-integer leaf module exposed via `pub mod fauna;` in `crates/elnath_sim/src/lib.rs`. No runtime `Simulation` or client callers wired yet (kept disjoint for parallel wave rollup). Exercised by 6 unit tests and 3 `proptest!` suites proving: exact `size_of::<CompanionBond>() == 16` and `align_of::<CompanionBond>() == 4` (`<= 4`); zero starvation, zero neglect decay, and `fast_forward`-invariance across `10_000` and `u32::MAX` dormant days plus partition equivalence (`fast_forward(a); fast_forward(b) == fast_forward(a + b)`) with warm reunion greeting on return; bounded trust (`0..=10_000 bp`), strictly monotonic `BondTier` (`Shy` -> `Curious` -> `Familiar` -> `Bonded`), deterministic species (`TownCat`, `RiverOtter`, `Swallow`, `Shiba`), and daily interaction/trust caps preventing spam grinding without penalties; checked `#[serde(try_from = "RawCompanionBond", into = "RawCompanionBond")]` + `#[serde(deny_unknown_fields)]` roundtrip and corruption rejection; and exhaustive 80-case `(Weather, Weather, TimeOfDay)` + 30-second `WorldClock` lookahead `bioindicator_cue` / `bioindicator_cue_at` coverage with `0` heap allocations verified under the counting allocator.

## Performance & Good Coding Practices Pass

- Pure integer deterministic arithmetic throughout both modules (`u8`/`u16`/`u32`/`u64`, fixed-point basis points `0..=10_000`, integer millimetres); zero floating-point types, zero wall-clock queries, zero `HashMap`/`HashSet`, zero non-test `.unwrap()`/`.expect()`, and zero heap allocations in step/lookup paths (`lint_hotpaths.py --strict`: `0` findings; counting allocator tests assert `0` calls / `0` bytes).
- `CompanionBond` layout is compile-time and unit-test asserted at `size_of == 16` and `align_of <= 4` with zero padding bytes; `FishingSession` is compile-time and unit-test asserted `Copy` with saturating counters and bounded line/tension/stamina invariants.
- Checked serde wire mirrors (`RawFishingSession`, `RawCompanionBond`) enforce `#[serde(deny_unknown_fields)]` and reject all out-of-range values and inconsistent cross-field states.

## Limitations

- Neither `fishing` nor `fauna` is wired into `Simulation`, `elnath_net`, or `elnath_client` yet (deferred to wave rollup for strict disjoint file ownership).
- Shared documentation indexes (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were intentionally not modified on this slice and will be refreshed at rollup.
- Full workspace/integration test suites outside `--lib fishing` and `--lib fauna`, GPU rendering runs, and human playtests were not run on this headless CPU slice.
