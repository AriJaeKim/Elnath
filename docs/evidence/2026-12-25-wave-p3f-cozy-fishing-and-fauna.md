# Wave P3-F (Cozy Sim Foundations): 60 Hz Integer Fishing & 16 B Zero-Guilt Companion Fauna

- Date: 2026-12-25 JST
- Tested commit: bd063c2bf5fdaa02fda009f6111ba0e47a535b78
- Base: origin/main at e24e76e84a66bbf57a3dfb79e1ca1d6c5cc0c826
- Host: Windows x86_64, CPU debug (`CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_sim --lib fishing -- --test-threads=4` | 12 | 0 | 0 (229 filtered out) |
| `cargo test --locked -p elnath_sim --lib fauna -- --test-threads=4` | 11 | 0 | 0 (230 filtered out) |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_sim/src/fishing.rs crates/elnath_sim/src/fauna.rs` | pass (exit 0; 0 findings across 2 runtime files) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` (after the evidence commit) | pass (exit 0; 0 findings) | 0 | 0 |
| `git diff --check origin/main..HEAD` (after the evidence commit) | pass (exit 0) | 0 | 0 |

## Callers checked

- `crates/elnath_sim/src/fishing.rs` (`FishingSession`, `FishingPhase`, `AccessibilityMode`, `FishSpecies`, `FishProfile`, `FishingInput`, `FishingTickOutcome`, `FishingError`, `select_species`, `deterministic_bite_wait_ticks`): new pure-integer `60 Hz` leaf module exposed via `pub mod fishing;` in `crates/elnath_sim/src/lib.rs`. No runtime `Simulation` or client callers wired yet (kept disjoint for parallel wave rollup). Exercised by 9 unit tests and 3 `proptest!` suites covering: `Copy` + zero heap allocations per `60 Hz` tick under the counting test allocator; soft-slip drag clutch engages smoothly without ever snapping the line (`tension_bp <= DRAG_CLUTCH_CEILING_BP < 10_000`) while tiring fish to a clean `Landed` finish; `AccessibilityMode::TOGGLE_HOLD` provides `180`-tick (`3_000 ms`, `>= 60` ticks) generous bite windows; `one_handed_parity` keeps a full cycle at or above `ONE_HANDED_MIN_CYCLE_TICKS` (`480` ticks), so its 2 presses (cast, then hook + reel toggle together) stay `<= 15.0 APM` at every legal cast distance (see APM pacing below); missed nibbles peacefully return to `Cast` and voluntary `release` transitions cleanly to `Released`; deterministic seeded species selection covers all 6 species; and `#[serde(try_from = "RawFishingSession", into = "RawFishingSession")]` + `#[serde(deny_unknown_fields)]` roundtrips every state visited by the tests while rejecting unknown fields, out-of-range basis points/distances/timers, and the unreachable phase states listed below.
- `crates/elnath_sim/src/fauna.rs` (`CompanionBond`, `CompanionSpecies`, `BondTier`, `CompanionInteraction`, `InteractionOutcome`, `FaunaError`, `BioindicatorCue`, `deterministic_species`, `bioindicator_cue`, `bioindicator_cue_at`): new pure-integer leaf module exposed via `pub mod fauna;` in `crates/elnath_sim/src/lib.rs`. No runtime `Simulation` or client callers wired yet (kept disjoint for parallel wave rollup). Exercised by 8 unit tests and 3 `proptest!` suites covering: exact `size_of::<CompanionBond>() == 16` and `align_of::<CompanionBond>() == 4` (`<= 4`); zero starvation, zero neglect decay, and `fast_forward`-invariance across `10_000` and `u32::MAX` dormant days plus partition equivalence (`fast_forward(a); fast_forward(b) == fast_forward(a + b)`) with warm reunion greeting on return; bounded trust (`0..=10_000 bp`), strictly monotonic `BondTier` (`Shy` -> `Curious` -> `Familiar` -> `Bonded`), deterministic species (`TownCat`, `RiverOtter`, `Swallow`, `Shiba`), and daily interaction/trust caps preventing spam grinding without penalties, including repeated `fast_forward` calls saturated at day `u32::MAX`; `remaining_daily_trust_bp` returning `0` on rolled-back days and once the daily interactions are used up; checked `#[serde(try_from = "RawCompanionBond", into = "RawCompanionBond")]` + `#[serde(deny_unknown_fields)]` roundtrip and corruption rejection; and exhaustive 80-case `(Weather, Weather, TimeOfDay)` + 30-second `WorldClock` lookahead `bioindicator_cue` / `bioindicator_cue_at` coverage with `0` heap allocations verified under the counting allocator.

## Blind-review fixes

- **APM pacing (P1):** seed `5000406851475733736` (Clear, Dawn, first cast, `3_000 mm`) previously landed an Ayu in `204` ticks with 2 presses (`35.29 APM`). With `one_handed_parity` active, the bite wait is now at least `480 - 2 - ceil((cast_mm - 500) / 34)` ticks (`404` at `3_000 mm`). No reel tick retrieves more than `34 mm`, so every cast-to-landing cycle takes at least `480` ticks. Tests cover that seed plus four others across all weathers at `3_000`, `12_000` and `40_000 mm` for three back-to-back cycles; a property test covers random seeds, distances, weathers and times. Standard mode keeps its seeded waits.
- **Daily cap at `u32::MAX` (P2):** `fast_forward` changes nothing unless the stored day advances, so saturated calls cannot refill the allowance.
- **Checked session state (P2):** deserialization rejects `clutch_slip_ticks > reel_ticks`; nonzero reel counters in `Idle`, `Cast` or `BiteWindow`; stamina above the species base; stamina drained or line retrieved faster than `reel_ticks` allows (including zero stamina in `BiteWindow`); changed line distance or tension before the first reel tick; and unreachable `Released` states, including one with no cast. Each rejection test starts from a valid session and checks the reported reason.
- **Remaining allowance (P3):** `remaining_daily_trust_bp` returns `0` for `day < last_interaction_day` or after `MAX_DAILY_INTERACTIONS`, matching `interact`.

## Performance & Good Coding Practices Pass

- Pure integer deterministic arithmetic throughout both modules (`u8`/`u16`/`u32`/`u64`, fixed-point basis points `0..=10_000`, integer millimetres); zero floating-point types, zero wall-clock queries, zero `HashMap`/`HashSet`, zero non-test `.unwrap()`/`.expect()`, and zero heap allocations in step/lookup paths (`lint_hotpaths.py --strict`: `0` findings; counting allocator tests assert `0` calls / `0` bytes).
- `CompanionBond` layout is compile-time and unit-test asserted at `size_of == 16` and `align_of <= 4` with zero padding bytes; `FishingSession` is compile-time and unit-test asserted `Copy` with saturating counters and bounded line/tension/stamina invariants.
- Checked serde wire mirrors (`RawFishingSession`, `RawCompanionBond`) enforce `#[serde(deny_unknown_fields)]` and reject out-of-range values and the cross-field states listed above.

## Limitations

- The `<= 15 APM` bound counts one press that submits `hook_set` and `reel_toggle` in the same tick. Client input binding must provide that press; submitting them separately adds an action. Extra casts after a voluntary release, and enabling parity after a bite has already started, are outside the bound.
- Checked deserialization does not replay a session: it cannot confirm that `species` matches the seed, because the weather and time at the bite are not stored.
- `remaining_daily_trust_bp` reports the daily allowance only and does not reflect the lifetime `MAX_TRUST_BP` ceiling.
- Neither `fishing` nor `fauna` is wired into `Simulation`, `elnath_net`, or `elnath_client` yet (deferred to wave rollup for strict disjoint file ownership).
- Shared documentation indexes (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were intentionally not modified on this slice and will be refreshed at rollup.
- Full workspace/integration test suites outside `--lib fishing` and `--lib fauna`, GPU rendering runs, and human playtests were not run on this headless CPU slice.
