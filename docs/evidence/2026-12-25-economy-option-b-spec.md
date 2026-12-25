# Economy Option B active daily sink tuning and Rust fixed-point spec

- Date: 2026-12-25 JST
- Tested commit: 9ca55db77522b5bd03050d5deabab86523063927
- Base: origin/main at 94645d3910886a651b5c870d6837d8bcd8920b35
- Host: Windows 11, AMD Ryzen 7 7800X3D 8-Core Processor, Python 3.14.7. Pure Python stdlib only; no GPU and no Rust build.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_economy_option_b.py" -v` | 15 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_economy_sim.py"` | 23 | 0 | 0 |
| `python -I -B tools/economy_option_b.py --summary --fail-on-no-winner` | pass, exit 0 (53.92 s) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 (884 crates, 42 assets) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass, exit 0 | 0 | 0 |

## Candidate sweep (365 and 1,000 world days)

All candidates were evaluated across `solo` (1p/16r), `seats16` (16p/16r), and `crowd64` (16p/64r) on seeds `7`, `42`, and `99` at both day 365 and day 1,000 (9 runs × 2 horizons = 18 snapshots per candidate). Every snapshot passed strict integer-only conservation (`faucet_raw - sink_raw == held_raw` on `players`, `residents`, and `all`).

Acceptance gates:
- Strict integer-only conservation on all sides (`LedgerError` count = 0).
- Zero runaway inflation: cumulative `faucet/sink <= 1.05` on `residents`, `players`, and `all`, plus zero `RUNAWAY_INFLATION` / `RUNAWAY_DEFLATION` 30-day window flags (`[1/1.15, 1.15]`).
- Bounded resident Gini: `<= 0.30` across all scenarios, seeds, and horizons.
- Player crafting and buying affordability: `100%` (`craft_successes == craft_attempts` and `buy_successes == buy_attempts`).

| Candidate | Cap | Spoil bps | Upkeep | Tax | Max res F/S d365 | Max res F/S d1000 | Max rec F/S d365 | Max rec F/S d1000 | Max Gini d365 | Max Gini d1000 | Min craft/buy | Min active share | Max store | Gates |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|---:|---|
| `cap_96_spoilage_5pct_tax_1` | 96 | 500 | 0 | 1 | 1.0592 | 1.0230 | 1.0273 | 1.1640 | 0.2541 | 0.2366 | 100%/100% | 0.887 | 92 | FAIL(infl) |
| `cap_64_upkeep_2_tax_1` | 64 | 0 | 2 | 1 | 1.0432 | 1.0162 | 0.9996 | 1.0504 | 0.3887 | 0.3760 | 100%/100% | 0.548 | 62 | FAIL(gini) |
| `cap_80_spoilage_3pct_upkeep_1_tax_1` | 80 | 300 | 1 | 1 | 1.0546 | 1.0211 | 1.0110 | 1.1152 | 0.3159 | 0.2978 | 100%/100% | 0.734 | 77 | FAIL(infl,gini) |
| `cap_64_spoilage_625bps_tax_1` | 64 | 625 | 0 | 1 | 1.0457 | 1.0177 | 1.0145 | 1.1159 | 0.2625 | 0.2346 | 100%/100% | 0.837 | 60 | PASS |
| `cap_80_spoilage_750bps_tax_1` | 80 | 750 | 0 | 1 | 1.0389 | 1.0163 | 1.0256 | 1.1542 | 0.2666 | 0.2418 | 100%/100% | 0.994 | 74 | FAIL(infl) |
| `cap_80_spoilage_1000bps_tax_1` | 80 | 1,000 | 0 | 1 | 1.0278 | 1.0127 | 1.0159 | 1.1437 | 0.2712 | 0.2409 | 100%/100% | 1.000 | 59 | PASS |
| **`cap_64_spoilage_1250bps_tax_1`** | **64** | **1,250** | **0** | **1** | **1.0216** | **1.0105** | **1.0070** | **1.1284** | **0.2716** | **0.2362** | **100%/100%** | **1.000** | **48** | **PASS (Winner)** |

### Why the three initial baselines failed and why `cap_64_spoilage_1250bps_tax_1` wins

1. **`cap_96_spoilage_5pct_tax_1` (`500 bps`)** holds a higher steady-state reserve (~64 raw/resident), so initial stock-up leaves day-365 cumulative `faucet/sink = 1.0592 > 1.05` and post-storm decay lags enough for the day-1,000 30-day window to reach `1.1640 > 1.15`.
2. **`cap_64_upkeep_2_tax_1` (`upkeep = 2`)** is regressive: low-gathering residents drain toward 0 while high-gathering residents peg near cap (`max Gini = 0.3887 > 0.30`), and 45.2% of burned supply is cap overflow rather than active sink.
3. **`cap_80_spoilage_3pct_upkeep_1_tax_1` (`300 bps + upkeep 1`)** misses both `faucet/sink <= 1.05` at day 365 (`1.0546`) and `Gini <= 0.30` (`0.3159`).
4. **`cap_64_spoilage_1250bps_tax_1` (`supply_cap = 64`, `spoilage_bps = 1_250` = 12.5% = exact `1/8`, `upkeep_raw = 0`, `stall_tax_raw = 1`)** wins cleanly across every axis:
   - **Zero cap overflow (`active_sink_share = 1.000`)**: active daily spoilage and stall tax absorb 100% of surplus (`max_store = 48 < 64`), leaving `supply_cap = 64` purely as a defensive ceiling against burst inflows or malformed saves.
   - **Tightest inflation bound**: max cumulative resident `faucet/sink` is `1.0216` at day 365 and `1.0105` at day 1,000, with zero `RUNAWAY_INFLATION` or `RUNAWAY_DEFLATION` flags.
   - **Progressive wealth compression**: floor integer division `supplies >> 3` leaves a spoilage-free 0..7 raw working reserve for low-gathering residents (`min_store >= 5`), keeping Gini at `<= 0.2716` (day 365) and `<= 0.2362` (day 1,000).
   - **Exact binary integer arithmetic**: `(supplies as u32 * 1_250 / 10_000) as u16 == supplies >> 3` for every `u16` in `0..=65_535` (verified exhaustively in `test_exact_shift_matches_basis_point_division_over_all_u16`).

### Before vs. after across scenarios (worst across seeds 7, 42, 99)

| Scenario | Day | Baseline res F/S | Winner res F/S | Baseline net raw | Winner net raw | Winner Gini | Winner store `[min, mean, max]` | Winner overflow / spoil / tax (sum 3 seeds) | Craft / buy |
|---|---:|---:|---:|---:|---:|---:|---|---|---|
| `solo` | 365 | 15.5140 | 1.0216 | 16,604 | 367 | 0.2453 | `[6, 18.98, 33]` | `0 / 47,040 / 533` | 100% / 100% |
| `solo` | 1,000 | 15.7967 | 1.0105 | 46,077 | 510 | 0.2102 | `[7, 24.27, 37]` | `0 / 130,551 / 1,455` | 100% / 100% |
| `seats16` | 365 | 5.2964 | 1.0162 | 26,844 | 514 | 0.1723 | `[13, 29.00, 42]` | `0 / 67,914 / 8,750` | 100% / 100% |
| `seats16` | 1,000 | 5.3314 | 1.0073 | 74,266 | 662 | 0.1861 | `[13, 32.98, 48]` | `0 / 190,078 / 24,048` | 100% / 100% |
| `crowd64` | 365 | 9.7861 | 1.0207 | 75,736 | 1,588 | 0.2716 | `[5, 21.18, 41]` | `0 / 197,254 / 8,742` | 100% / 100% |
| `crowd64` | 1,000 | 9.8252 | 1.0095 | 210,358 | 2,214 | 0.2362 | `[7, 25.78, 47]` | `0 / 548,650 / 24,029` | 100% / 100% |

Autonomous 0-player village (`players = 0, residents = 16`, seeds `7, 42, 99`, day 365) also stays bounded (`faucet/sink <= 1.05`, `Gini <= 0.30`, `overflow == 0`, zero runaway flags).

## Rust fixed-point implementation specification

This section specifies the exact integer constants, fixed-tick equations, call sites, and invariants for the follow-up Rust implementation in `crates/elnath_sim`. No `.rs` files were modified in this slice.

### 1. Locked integer constants (`crates/elnath_sim/src/routine.rs` & `craft.rs`)

```rust
/// Basis-point denominator (100.00%).
pub const ECONOMY_BPS_DENOM: u32 = 10_000;
/// Hard ceiling on a resident's stored raw supplies (`Routine::supplies`).
pub const MAX_RESIDENT_SUPPLIES: u16 = 64;
/// Daily proportional workshop spoilage in basis points (12.50% = exact 1/8).
pub const DAILY_SPOILAGE_BPS: u32 = 1_250;
/// Exact right-shift equivalent to DAILY_SPOILAGE_BPS / ECONOMY_BPS_DENOM.
pub const DAILY_SPOILAGE_SHIFT: u32 = 3;
/// Flat daily workshop upkeep in raw units (disabled in Option B winner).
pub const DAILY_UPKEEP_RAW: u16 = 0;
/// Raw units burned as stall upkeep tax on each `RegionIntent::Buy` (from `BUY_COST = 3`).
pub const STALL_TAX_RAW: usize = 1;
/// Net raw units credited to the resident seller per `RegionIntent::Buy` (`BUY_COST - STALL_TAX_RAW`).
pub const SELLER_NET_RAW: u16 = (BUY_COST - STALL_TAX_RAW) as u16; // 2
/// Fixed-tick cadence for daily sink application (`DAY_SECONDS * TICKS_PER_SECOND`).
pub const DAY_TICKS: u64 = DAY_SECONDS * TICKS_PER_SECOND as u64; // 14_400

const _: () = {
    assert!(MAX_RESIDENT_SUPPLIES >= 7); // >= AMPLE (one 30s period max work count + 1)
    assert!(STALL_TAX_RAW < BUY_COST);
    assert!(ECONOMY_BPS_DENOM % DAILY_SPOILAGE_BPS == 0);
    assert!(ECONOMY_BPS_DENOM / DAILY_SPOILAGE_BPS == (1u32 << DAILY_SPOILAGE_SHIFT));
};
```

### 2. Fixed-tick integer equations

All arithmetic is integer-only (`u16` / `u32`), monotonic, overflow-free (`u16::MAX as u32 * 10_000 = 655_350_000 < u32::MAX`), and uses zero floating-point operations:

1. **Bounded supply deposit (`Routine::store_supplies`):**
   Given current `s = self.supplies` (`0 <= s <= MAX_RESIDENT_SUPPLIES`) and incoming `amount: u16`:
   ```rust
   pub(crate) fn store_supplies(&mut self, amount: u16) -> u16 {
       let room = MAX_RESIDENT_SUPPLIES.saturating_sub(self.supplies);
       let kept = amount.min(room);
       self.supplies += kept;
       amount - kept // exact overflow burned to store_overflow sink
   }
   ```
   Conservation identity: `kept + overflow == amount`, and `self.supplies_after == self.supplies_before + kept <= MAX_RESIDENT_SUPPLIES`.

2. **Stall purchase split (`Routine::sell`):**
   Player pays `BUY_COST = 3` raw units via `Crafter::pay` (unchanged player cost and 100% affordability). Seller calls:
   ```rust
   let _overflow = self.store_supplies(SELLER_NET_RAW);
   ```
   Conservation identity: `BUY_COST (3) == STALL_TAX_RAW (1, burned) + kept + overflow`.

3. **End-of-day active sink (`Routine::apply_daily_sink`):**
   Executed once per completed world day for every resident in the region:
   ```rust
   #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
   pub(crate) struct DailySinkLoss {
       pub spoiled: u16,
       pub upkeep: u16,
   }

   pub(crate) fn apply_daily_sink(&mut self) -> DailySinkLoss {
       let spoiled = ((u32::from(self.supplies) * DAILY_SPOILAGE_BPS) / ECONOMY_BPS_DENOM) as u16;
       // Algebraically identical to `self.supplies >> DAILY_SPOILAGE_SHIFT` for DAILY_SPOILAGE_BPS == 1_250.
       let after_spoilage = self.supplies - spoiled;
       let upkeep = after_spoilage.min(DAILY_UPKEEP_RAW);
       self.supplies = after_spoilage - upkeep;
       DailySinkLoss { spoiled, upkeep }
   }
   ```
   Conservation identity: `self.supplies_after + loss.spoiled + loss.upkeep == self.supplies_before`, and `0 <= self.supplies_after <= self.supplies_before`.

### 3. Exact `elnath_sim` call sites and `fast_forward` parity

- **All four supply-credit sites in `crates/elnath_sim/src/routine.rs`** replace `saturating_add(...)` with `self.store_supplies(...)`:
  1. `Routine::meet` (`helped == true`): `self.store_supplies(1)`
  2. `Routine::sell`: `self.store_supplies(SELLER_NET_RAW)` (`STALL_TAX_RAW = 1` burned)
  3. `Routine::receive` (`SupplyShortage` raw gift): `self.store_supplies(1)`
  4. `Routine::decide_amid` (`Goal::Gather` completion): `self.store_supplies(1)`
- **Daily boundary cadence (zero new saved fields):**
  - In `Simulation::step_with_decisions`: inside `if deciding` (`next.is_multiple_of(u64::from(TICKS_PER_SECOND))`), when `second > 0 && second.is_multiple_of(DAY_SECONDS)` (equivalently `next > 0 && next.is_multiple_of(DAY_TICKS)`), apply `resident.routine.apply_daily_sink()` to every resident before that second's `decide` loop.
  - In `Simulation::fast_forward`: inside `for second in *tick / rate + 1..=to / rate`, apply the exact same `if second > 0 && second.is_multiple_of(DAY_SECONDS)` loop before `decide`.
  - Because `step_with_decisions` and `fast_forward` evaluate the exact same integer sequence of `second = 1, 2, ...`, dormant catch-up and live stepping produce bit-for-bit identical `supplies` and `Atlas::digest` with zero new checkpoint fields.
- **Checkpoint validation (`Routine::valid`):** add `self.supplies <= MAX_RESIDENT_SUPPLIES` so saves tampered above cap are rejected on `Simulation::restore` / `Atlas::restore`.
- **Flooded-road isolation:** `Game` (terminal fixture in `crates/elnath_sim/src/lib.rs`) calls `Routine::decide` without `Simulation::step_with_decisions`, so terminal flooded-road saves and replay remain untouched.
- **Replay & protocol impact when wired in Rust:** changing `sell`, `store_supplies`, and daily spoilage alters resident `supplies` trajectories and region digests relative to protocol 9; the follow-up Rust PR must bump `PROTOCOL_ID` (if net peers replicate/replay region digests), update pinned `atlas_codec` / `economy_stress` expectations, and extend `tools/test_economy_sim.py` to pin the new Rust constants.

## Performance and coding-practices notes

- **Performance pass:** `tools/economy_option_b.py` reuses `economy_sim.Resident`'s period memoization unchanged (valid because `supply_cap >= eco.AMPLE = 7`) and executes the entire 7-candidate × 3-scenario × 3-seed × 1,000-day sweep in 53.92 s (single-candidate 365d+1,000d matrix in ~7.7 s). In Rust, `apply_daily_sink` runs once every 14,400 ticks (`O(residents.len())` integer shifts/subtractions, zero heap allocations).
- **Good coding practices pass:** pure Python standard library only; zero edits to `tools/economy_sim.py` or `.rs` files; no monkey-patching of `economy_sim` globals (`OptionBVillage` and `OptionBPlayer` subclass cleanly); strict `int` validation on all policy fields (`type(v) is int`); exclusive file creation (`"x"`) on exports; explicit `LedgerError` on any conservation or cap breach.

## Callers checked

None in the game binaries. `tools/economy_option_b.py` is an offline developer tuning CLI, and `tools/test_economy_option_b.py` is automatically discovered by CI's `tools/test_*.py` loop.

## Limitations

- This slice is a pure-Python offline forecast and specification. No Rust crate was modified, compiled, or tested, and no GPU run or human playtest applies.
- `economy_sim.py` models fixed daily player habits (120 s play, 50% buy chance, deterministic pack trimming). Real player trading bursts, future currency/player-to-player markets, and trust saturation (`MAX_TRUST = 100`) remain outside this model.
- Resident upper-tier craft share (`TIER_INFLATION:resident`) is orthogonal to raw-material supply sinks and remains flagged in long horizons as in `economy_sim.py`.
- `tools/economy_option_b.py` ran on Windows 11 only (Python 3.14.7).
