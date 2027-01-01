# Pass 180 #3 — Offline Bridge-Repair Economics Study

- Date: 2027-01-01 JST
- Base: `origin/main` at `e0b3c757936a196b7e47d1f42f47a0b319430bc9`
- Scope: Offline economics and timing study only; **zero** edits to `crates/elnath_sim/`, `crates/elnath_core/`, or `content/valley.json`.
- Host: Windows 11, CPU only (`python -I -X utf8`).

## Executive Summary

- On `origin/main` (`e0b3c757`), the flooded-road bridge-repair fixture runs at **30 Hz** (`EXPEDITION_TICKS_PER_SECOND = 30`, `EXPEDITION_MM_PER_TICK = 150`).
- Solo Ridge completion takes **`10,800` ticks (`360.0 s`)**; the canonical Ford + `Wait(270)` handoff path (`seal_handoff_and_ford_credit_both_characters`, waiting `270` ticks from arrival phase `360` to the last safe start at phase `180`, whereas minimum ebb wait from phase `360` is `90` ticks and closed bank phases `181..=449` span `269` phases) completes at **`8,370` ticks (`279.0 s`)**.
- The verified elapsed advantage of the Ford route over the Ridge under that `Wait(270)` benchmark (`10,800 - 8,370`) is **`2,430` ticks (`81.0 s`)** solo, yielding a worst-case 2-party coordination break-even of **`1,215` ticks (`40.5 s`)** per player.
- **`OFFER_TICKS = 900` (`30.0 s`)** sits safely below both thresholds for the current 2-seat fixture (`37.04%` of solo elapsed savings; `74.07%` of 2-party break-even, leaving `+315` ticks / `+10.5 s` per player of headroom, or `+630` player-ticks net surplus).
- Scaling the same `OFFER_TICKS = 900` window to **3 or 4 players** crosses break-even under `2,430`-tick savings (`810.0` ticks at `N = 3`, `-90` ticks deficit; `607.5` ticks at `N = 4`, `-292.5` ticks deficit). No runtime constants are changed today; recommendations are recorded for future M2/M3 multi-seat tuning.

---

## 1. Verified Source Constants (`origin/main` `e0b3c757`)

Every constant below was read directly from `origin/main` (`e0b3c757936a196b7e47d1f42f47a0b319430bc9`) with zero source modifications.

### Tick Rate, Speed & Offer Window

| Constant / Field | Value | Units | Exact Source |
|---|---:|---|---|
| `TICKS_PER_SECOND` | `60` | Hz (region sim) | `crates/elnath_core/src/lib.rs:28` |
| `EXPEDITION_TICKS_PER_SECOND` | `30` | Hz (flooded road) | `crates/elnath_core/src/lib.rs:33` |
| `EXPEDITION_MM_PER_TICK` | `150` | mm/tick (`4.5 m/s`) | `crates/elnath_core/src/lib.rs:35` |
| `OFFER_TICKS` | `900` | expedition ticks (`30.0 s`) | `crates/elnath_sim/src/lib.rs:145` |
| `FORD_ADVICE_PHASE` | `150` | expedition ticks (`5.0 s`) | `crates/elnath_sim/src/lib.rs:151` |
| `VALLEY_SEED` | `42` | world clock seed | `crates/elnath_sim/src/lib.rs:147` |
| `INTERACTION_RADIUS_M` | `2.0` | metres | `crates/elnath_sim/src/lib.rs:148` |

### Route Geometry & Tide Cycle (`content/valley.json`)

| Field | Value | Derived Ticks (`ceil(mm / 150)`) | Seconds (`@ 30 Hz`) | Exact Source |
|---|---:|---:|---:|---|
| `ridge_mm` | `810,000` | `5,400` | `180.0` | `content/valley.json:7` |
| `ford_mm` | `405,000` | `2,700` | `90.0` | `content/valley.json:8` |
| `water_mm` | `27,000` | `180` | `6.0` | `content/valley.json:9` |
| `approach_mm()` | `189,000` | `1,260` | `42.0` | `crates/elnath_core/src/lib.rs:153-155` (`(ford_mm - water_mm) / 2`) |
| `exit_mm` | `189,000` | `1,260` | `42.0` | `crates/elnath_sim/src/lib.rs:244,588` (`ford_mm - water_mm - approach_mm`) |
| `bridge_mm` | `45,000` | `300` | `10.0` | `content/valley.json:10` |
| `period_ticks` | `450` | `450` | `15.0` | `content/valley.json:11` |
| `warning_tick` | `270` | `270` | `9.0` | `content/valley.json:12` |
| `surge_tick` | `360` | `360` | `12.0` | `content/valley.json:13` |
| `last_start` | `180` | `180` | `6.0` | `crates/elnath_sim/src/lib.rs:250` (`surge_tick - water`) |
| Closed bank phases (`181..=449`) | `269` phases | `269` max forced wait | `8.97` | `period_ticks - (last_start + 1)` (`450 - 181`; `Wait(270)` spans arrival `360` → `180`) |

### Party Scaling, Journal Limits & Reward/Sink Rules

| Rule / Constant | Value | Exact Source |
|---|---|---|
| Active expedition seats | `2` (`Actor::A`, `Actor::B`; seats `>= 2` observe) | `crates/elnath_core/src/lib.rs:159-172`, `crates/elnath_sim/src/lib.rs:300` |
| `MAX_COMMANDS` | `2,048` turns total | `crates/elnath_sim/src/journal.rs:9` |
| `COMMANDS_PER_SEAT` | `1,024` turns per seat (`MAX_COMMANDS / 2`) | `crates/elnath_sim/src/expedition.rs:64` |
| `HOME_AND_DELIVERY` | `2` reserved turns once carrying | `crates/elnath_sim/src/expedition.rs:65` |
| Starter cache & seal craft | `1` starter cache per player (`claimed`), `0` ticks elapsed for `Cache`/`Craft`/`Offer`/`Take` | `crates/elnath_sim/src/lib.rs:535-564` |
| Seal consumption (sink) | Consumed on successful `Wade` (`player.stamp = player.seal.take()`); **preserved** on `SweptBack`; remaining seals/ingredients cleared on `Deliver` | `crates/elnath_sim/src/lib.rs:589-594,659-663` |
| Bridge repair reward | `2` fittings (`BridgeState::fittings`), opens `300`-tick `Cross` (`bridge_mm`) and personal `Inspection` (`600` ticks round-trip) | `crates/elnath_sim/src/expedition.rs:22-24`, `crates/elnath_sim/src/lib.rs:666-679` |
| Potter standing & store reward | `potter_routine.meet(..., helped=true)` for `carrier`, and separately for distinct `maker != carrier`: `+1` favour, `+1` potter workshop supply (cap `MAX_RESIDENT_SUPPLIES = 64`), resets `Goal::Gather` need, records `Event::HelpedByPlayer` | `crates/elnath_sim/src/lib.rs:649-658`, `crates/elnath_sim/src/routine.rs:39,452-465` |
| Region broadsheet salience | `BroadsheetTemplate::BridgeRepaired => 900` (second only to `GogaiBulletin => 950`) | `crates/elnath_sim/src/chronicle.rs:125-126` |
| Region economy reference rates | `BARTER_TICKS = 60` (`@ 60 Hz`), `BARTER_COST = 2` raw, `BUY_COST = 3` raw, `STALL_TAX_RAW = 1`, `SELLER_NET_RAW = 2`, `DAILY_SPOILAGE_BPS = 1,250` (`12.5%/day`) | `crates/elnath_sim/src/craft.rs:80-85`, `crates/elnath_sim/src/routine.rs:42-47` |

---

## 2. Exact Route Arithmetic & Break-Even Verification

Return from `Depot` to `Town` (`Home`) always uses `ridge_mm = 810,000 mm` (`5,400` ticks, `crates/elnath_sim/src/lib.rs:620-628`).

| Route / Case | Outbound (ticks) | Bank Wait (ticks) | Return (ticks) | Total Elapsed (ticks / s) | Savings vs. Ridge (ticks / s) | Source Test Reference |
|---|---:|---:|---:|---:|---:|---|
| Solo Ridge (`Ridge` + `Home`) | `5,400` | `0` | `5,400` | `10,800` (`360.00 s`) | `0` (`0.00 s`) | `ridge_repair_then_personal_inspection` (`tests/expedition.rs:43`) |
| Ford, zero bank wait (`bank_phase in [0, 180]`) | `2,700` | `0` | `5,400` | `8,100` (`270.00 s`) | `+2,700` (`+90.00 s`) | `ford_forecast_matches_all_departures` (`181/450` phases) |
| Ford, tick-0 start + minimal ebb wait (`Wait(90)` to phase `0`) | `2,700` | `90` | `5,400` | `8,190` (`273.00 s`) | `+2,610` (`+87.00 s`) | `Wait(90)` exercised in `simultaneous_claims_have_one_winner_and_only_their_trip_counts` (`tests/expedition.rs:106`); `8,190` derived (`2,700 + 90 + 5,400`) |
| Ford, mean over all `450` uniform departure phases | `2,700` | `80.70` (`807/10`) | `5,400` | `8,180.70` (`272.69 s`) | `+2,619.30` (`+87.31 s`) | Exact sweep over `0..450` |
| Ford, worst forced bank wait (`bank_phase = 181`, `Wait(269)`) | `2,700` | `269` | `5,400` | `8,369` (`278.97 s`) | `+2,431` (`+81.03 s`) | `ford_forecast` (`last_start + 1 = 181`, `269` closed phases `181..=449`) |
| **Ford, canonical `Wait(270)` (arrival phase `360` → last safe start `180`)** | **`2,700`** | **`270`** | **`5,400`** | **`8,370` (`279.00 s`)** | **`+2,430` (`+81.00 s`)** | `seal_handoff_and_ford_credit_both_characters` (`tests/expedition.rs:73-79`) |

### Party-Size Sensitivity Table (`N = 1..=4` Players vs. `OFFER_TICKS = 900`)

Define the **per-player coordination break-even** as `S / N`, where `S` is the elapsed ticks saved by the Ford route over the Ridge and `N` is the number of players coordinating across the offer window. **`N × OFFER_TICKS` is a worst-case upper bound** assuming all `N` players sit idle until the full `900`-tick expiry window elapses; in normal play, the offer releases early via `Take` (`crates/elnath_sim/src/lib.rs:556-564`), `Cancel` (`lib.rs:565-566`), partner departure (`lib.rs:574`), or crate `Pickup` (`lib.rs:604`). Under `origin/main`, `N = 1..2` are live active seats (`Actor::A`, `Actor::B`); `N = 3..4` model future M2/M3 multi-seat party scaling (or 2 active seats plus 1–2 waiting observers).

#### A. Canonical `Wait(270)` Benchmark Savings (`S = 2,430` ticks / `81.00 s`)

| Party Size `N` | Break-Even `2,430 / N` (ticks / s) | `OFFER_TICKS` Share of Break-Even | Headroom (`BE - 900`) | Worst-Case `N × OFFER_TICKS` | Net Party Surplus (`2,430 - N×900`) | Status |
|---:|---:|---:|---:|---:|---:|---|
| `1` (solo) | `2,430.00` (`81.00 s`) | `37.04%` | `+1,530.00` (`+51.00 s`) | `900` | `+1,530` (`+51.00 s`) | **Surplus** |
| `2` (current cap) | **`1,215.00` (`40.50 s`)** | **`74.07%`** | **`+315.00` (`+10.50 s`)** | **`1,800`** | **`+630` (`+21.00 s`)** | **Surplus** |
| `3` (M2/M3 projected) | `810.00` (`27.00 s`) | `111.11%` | `-90.00` (`-3.00 s`) | `2,700` | `-270` (`-9.00 s`) | **Deficit** |
| `4` (M2/M3 projected) | `607.50` (`20.25 s`) | `148.15%` | `-292.50` (`-9.75 s`) | `3,600` | `-1,170` (`-39.00 s`) | **Deficit** |

#### B. Zero-Wait Best-Case Savings (`S = 2,700` ticks / `90.00 s`)

| Party Size `N` | Break-Even `2,700 / N` (ticks / s) | `OFFER_TICKS` Share of Break-Even | Headroom (`BE - 900`) | Worst-Case `N × OFFER_TICKS` | Net Party Surplus (`2,700 - N×900`) | Status |
|---:|---:|---:|---:|---:|---:|---|
| `1` (solo) | `2,700.00` (`90.00 s`) | `33.33%` | `+1,800.00` (`+60.00 s`) | `900` | `+1,800` (`+60.00 s`) | **Surplus** |
| `2` (current cap) | `1,350.00` (`45.00 s`) | `66.67%` | `+450.00` (`+15.00 s`) | `1,800` | `+900` (`+30.00 s`) | **Surplus** |
| `3` (M2/M3 projected) | `900.00` (`30.00 s`) | `100.00%` | `0.00` (`0.00 s`) | `2,700` | `0` (`0.00 s`) | **Exact Break-Even** |
| `4` (M2/M3 projected) | `675.00` (`22.50 s`) | `133.33%` | `-225.00` (`-7.50 s`) | `3,600` | `-900` (`-30.00 s`) | **Deficit** |

---

## 3. Failure, Expiry & Tide Windows

1. **Offer expiry (`OFFER_TICKS = 900`, `30.0 s`):**
   - `Offer` sets `offer_until = Some(v.tick + 900)` (`crates/elnath_sim/src/lib.rs:553-554`). While `offer_until.is_some()`, only the offering player is locked from departing (`can_depart`, `lib.rs:341-343`); the other player can still accept (`Take`, `lib.rs:556-564`), cancel (`Cancel`, `lib.rs:565-566`), or depart (`Ridge`/`Ford`, `lib.rs:574`), each of which clears `offer_until` immediately.
   - `step` clears `offer_until` when `end <= now` (`lib.rs:407-411`, verified by `offer_expires_on_tick_900` at `tests/expedition.rs:123-135`).
   - Crate `Pickup` (`lib.rs:604`) also clears `offer_until` for both players, preventing stale locks.
   - `OFFER_TICKS = 900` equals exactly **2 full tide periods** (`2 × 450 = 900` ticks), so an expired offer never forces a player to miss more than two tide cycles.

2. **Tide departure windows (`450` town phases):**
   - `bank_phase = (town_phase + 1,260) % 450 = (town_phase + 360) % 450`.
   - **Finishes immediately (`bank_phase in [0, 180]`):** `181 / 450` (`40.22%`), of which `151 / 450` (`33.56%`) are within `FORD_ADVICE_PHASE = 150`.
   - **Swept back if attempted (`bank_phase in [181, 359]`):** `179 / 450` (`39.78%`). Optimal bank wait is `450 - bank_phase` (`91..269` ticks).
   - **Refused immediately (`bank_phase in [360, 449]`):** `90 / 450` (`20.00%`). Optimal bank wait is `450 - bank_phase` (`1..90` ticks).

3. **Swept-back penalty & recovery (`bank_phase = 181`, worst-case late entry):**
   - `step` sweeps when `t.water && phase >= surge_tick` and still increments `v.tick` by `1` (`lib.rs:391-399`). Starting `Wade` at `bank_phase = 181` burns `(360 - 181) + 1 = 180` ticks (`6.0 s`), ending at `phase = 361` with the seal **preserved** at `Place::Bank`.
   - **Retry Ford after ebb:** wait `450 - 361 = 89` ticks (`2.97 s`) to `phase = 0`, then `Wade` (`1,440`) + `Home` (`5,400`) → total **`8,369` ticks** (still `+2,431` ticks ahead of Ridge, and preserves maker credit).
   - **Bail out to Ridge (`Home` from `Bank` + `Ridge` + `Home`):** `1,260 + 180 + 1,260 + 5,400 + 5,400` → total **`13,500` ticks** (`-2,700` ticks / `-90.0 s` worse than Ridge from the start, plus zero maker credit, matching `entry_at_181_fails_then_ridge_earns_no_maker_credit`).

---

## 4. Recommendations for Future M2/M3 Tuning (No Code Changes Today)

1. **Keep `OFFER_TICKS = 900` unchanged for the 2-seat fixture:** It sits at `74.07%` of the `1,215`-tick worst-case 2-party break-even (`+315` ticks/player margin), spans exactly two tide periods, and preserves all existing replay digests (`offer_expires_on_tick_900`).
2. **Gate any `N >= 3` party expansion on shortening `OFFER_TICKS` and scoping offer cancellation:** Under `origin/main`, `can_depart` (`lib.rs:341-343`) locks only the offering player, and a departure by the other player cancels the offer (`lib.rs:574`). At `N = 3`, a worst-case `900`-tick hold already exceeds the `810`-tick canonical break-even; at `N = 4`, it exceeds even the `675`-tick zero-wait break-even. For M2/M3 multi-seat expeditions, cap `OFFER_TICKS` at `<= 600` (`20.0 s`) and scope offer cancellation to the intended recipient (or allow an offerer to self-cancel on departure) rather than letting any third party's departure abort an active handoff.
3. **Surface the retry-vs-bail comparison on `SweptBack`:** Retrying the Ford after a worst-case `bank_phase = 181` sweep finishes in `8,369` ticks (`+2,431` vs Ridge), whereas bailing back to town for the Ridge costs `13,500` ticks (`-2,700` vs Ridge). Once the desktop HUD exposes `FordForecast` (currently terminal-only), showing the `<= 89`-tick ebb wait after a sweep prevents players from taking the `5,131`-tick bailout trap.
4. **Separate expedition-reward scaling before M3 multi-seed:** Currently a 2-player distinct-maker repair grants `2` total potter favours/supplies (`1` carrier + `1` maker) vs `1` solo. Keep that 2-contributor cap when adding observer seats so multi-player parties cannot multiply potter store injections.

---

## 5. Deterministic Verification Script & Recorded Output

Command executed:

```powershell
@'
import json
from fractions import Fraction

with open("content/valley.json", encoding="utf-8") as f:
    v = json.load(f)

TPS = v["ticks_per_second"]  # EXPEDITION_TICKS_PER_SECOND = 30
MM_PER_TICK = 150            # EXPEDITION_MM_PER_TICK = 150
OFFER_TICKS = 900            # crates/elnath_sim/src/lib.rs:145
FORD_ADVICE_PHASE = 150      # crates/elnath_sim/src/lib.rs:151

def div_ceil(a: int, b: int) -> int:
    return (a + b - 1) // b

ridge_ticks = div_ceil(v["ridge_mm"], MM_PER_TICK)
approach_mm = (v["ford_mm"] - v["water_mm"]) // 2
exit_mm = v["ford_mm"] - v["water_mm"] - approach_mm
approach_ticks = div_ceil(approach_mm, MM_PER_TICK)
water_ticks = div_ceil(v["water_mm"], MM_PER_TICK)
exit_ticks = div_ceil(exit_mm, MM_PER_TICK)
ford_outbound = approach_ticks + water_ticks + exit_ticks
bridge_ticks = div_ceil(v["bridge_mm"], MM_PER_TICK)

period = v["period_ticks"]
warning_tick = v["warning_tick"]
surge_tick = v["surge_tick"]
last_start = surge_tick - water_ticks
closed_window = period - last_start  # 450 - 180 = 270

ridge_total = ridge_ticks + ridge_ticks
ford_zero_wait = ford_outbound + ridge_ticks
ford_tick0_ebb = ford_outbound + (period - (approach_ticks % period)) + ridge_ticks
ford_worst_wait = ford_outbound + (period - (last_start + 1)) + ridge_ticks
ford_canonical_wait270 = ford_outbound + closed_window + ridge_ticks

savings_zero_wait = ridge_total - ford_zero_wait
savings_tick0_ebb = ridge_total - ford_tick0_ebb
savings_worst_wait = ridge_total - ford_worst_wait
savings_canonical = ridge_total - ford_canonical_wait270

finishes = swept = refused = within_advice = 0
wait_sum = 0
for town_phase in range(period):
    bank_phase = (town_phase + approach_ticks) % period
    if bank_phase >= surge_tick:
        refused += 1
        wait_sum += period - bank_phase
    elif bank_phase <= last_start:
        finishes += 1
        if bank_phase <= FORD_ADVICE_PHASE:
            within_advice += 1
    else:
        swept += 1
        wait_sum += period - bank_phase

mean_wait = Fraction(wait_sum, period)
mean_ford_total = ford_zero_wait + mean_wait
mean_savings = ridge_total - mean_ford_total

swept_181_burn = (surge_tick - (last_start + 1)) + 1
swept_181_retry_wait = period - (surge_tick + 1)
swept_181_retry_total = approach_ticks + swept_181_burn + swept_181_retry_wait + water_ticks + exit_ticks + ridge_ticks
swept_181_bail_total = approach_ticks + swept_181_burn + approach_ticks + ridge_ticks + ridge_ticks

print(f"TPS={TPS} MM_PER_TICK={MM_PER_TICK} OFFER_TICKS={OFFER_TICKS} ({OFFER_TICKS/TPS:.2f}s)")
print(f"Legs: ridge={ridge_ticks} approach={approach_ticks} water={water_ticks} exit={exit_ticks} ford_out={ford_outbound} bridge={bridge_ticks}")
print(f"Tide: period={period} warning={warning_tick} surge={surge_tick} last_start={last_start} closed_window={closed_window}")
print(f"Totals: ridge={ridge_total} ford_zero_wait={ford_zero_wait} ford_tick0_ebb={ford_tick0_ebb} ford_worst_wait={ford_worst_wait} ford_wait270={ford_canonical_wait270}")
print(f"Savings: zero_wait={savings_zero_wait} tick0_ebb={savings_tick0_ebb} worst_wait={savings_worst_wait} canonical_wait270={savings_canonical}")
print(f"Swept181: burn={swept_181_burn} retry_wait={swept_181_retry_wait} retry_total={swept_181_retry_total} bail_total={swept_181_bail_total} bail_delta={ridge_total - swept_181_bail_total:+d}")
print(f"Phases ({period}): finishes={finishes} (within_advice={within_advice}) swept={swept} refused={refused}")
print(f"Mean wait={mean_wait} ({float(mean_wait):.4f} ticks / {float(mean_wait)/TPS:.4f}s), mean_savings={mean_savings} ({float(mean_savings):.4f} ticks)")
print("Party sensitivity (canonical_wait270=2430 vs OFFER_TICKS=900):")
for n in range(1, 5):
    be = Fraction(savings_canonical, n)
    margin = be - OFFER_TICKS
    ratio_pct = float(Fraction(OFFER_TICKS, be) * 100)
    party_overhead = n * OFFER_TICKS
    net_party_ticks = savings_canonical - party_overhead
    print(f"  N={n}: break_even={float(be):.2f}t ({float(be)/TPS:.2f}s) | offer_margin={float(margin):+.2f}t | offer/be={ratio_pct:.2f}% | N*OFFER={party_overhead}t | net={net_party_ticks:+d}t")
print("Party sensitivity (zero_wait=2700 vs OFFER_TICKS=900):")
for n in range(1, 5):
    be = Fraction(savings_zero_wait, n)
    margin = be - OFFER_TICKS
    ratio_pct = float(Fraction(OFFER_TICKS, be) * 100)
    party_overhead = n * OFFER_TICKS
    net_party_ticks = savings_zero_wait - party_overhead
    print(f"  N={n}: break_even={float(be):.2f}t ({float(be)/TPS:.2f}s) | offer_margin={float(margin):+.2f}t | offer/be={ratio_pct:.2f}% | N*OFFER={party_overhead}t | net={net_party_ticks:+d}t")
assert savings_canonical == 2430
assert Fraction(savings_canonical, 2) == 1215
assert finishes == 181 and swept == 179 and refused == 90
assert swept_181_retry_total == 8369 and swept_181_bail_total == 13500
print("ALL_ASSERTIONS_PASSED")
'@ | python -I -X utf8 -
```

Exact recorded stdout (exit code `0`):

```text
TPS=30 MM_PER_TICK=150 OFFER_TICKS=900 (30.00s)
Legs: ridge=5400 approach=1260 water=180 exit=1260 ford_out=2700 bridge=300
Tide: period=450 warning=270 surge=360 last_start=180 closed_window=270
Totals: ridge=10800 ford_zero_wait=8100 ford_tick0_ebb=8190 ford_worst_wait=8369 ford_wait270=8370
Savings: zero_wait=2700 tick0_ebb=2610 worst_wait=2431 canonical_wait270=2430
Swept181: burn=180 retry_wait=89 retry_total=8369 bail_total=13500 bail_delta=-2700
Phases (450): finishes=181 (within_advice=151) swept=179 refused=90
Mean wait=807/10 (80.7000 ticks / 2.6900s), mean_savings=26193/10 (2619.3000 ticks)
Party sensitivity (canonical_wait270=2430 vs OFFER_TICKS=900):
  N=1: break_even=2430.00t (81.00s) | offer_margin=+1530.00t | offer/be=37.04% | N*OFFER=900t | net=+1530t
  N=2: break_even=1215.00t (40.50s) | offer_margin=+315.00t | offer/be=74.07% | N*OFFER=1800t | net=+630t
  N=3: break_even=810.00t (27.00s) | offer_margin=-90.00t | offer/be=111.11% | N*OFFER=2700t | net=-270t
  N=4: break_even=607.50t (20.25s) | offer_margin=-292.50t | offer/be=148.15% | N*OFFER=3600t | net=-1170t
Party sensitivity (zero_wait=2700 vs OFFER_TICKS=900):
  N=1: break_even=2700.00t (90.00s) | offer_margin=+1800.00t | offer/be=33.33% | N*OFFER=900t | net=+1800t
  N=2: break_even=1350.00t (45.00s) | offer_margin=+450.00t | offer/be=66.67% | N*OFFER=1800t | net=+900t
  N=3: break_even=900.00t (30.00s) | offer_margin=+0.00t | offer/be=100.00% | N*OFFER=2700t | net=+0t
  N=4: break_even=675.00t (22.50s) | offer_margin=-225.00t | offer/be=133.33% | N*OFFER=3600t | net=-900t
ALL_ASSERTIONS_PASSED
```

---

## Commands

| Command | Result |
|---|---|
| `python -I -X utf8 -` (verification script above) | `pass` (exit `0`, `ALL_ASSERTIONS_PASSED`) |
| `python -I -B tools/generate_architecture_map.py --check` | `pass` (exit `0`) |
| `git diff --check` | `pass` (exit `0`) |
| `git diff --name-only e0b3c757` | Only `docs/BACKLOG.md` and `docs/evidence/2027-01-01-pass180-bridge-repair-economics-study.md` (`0` files under `crates/`) |

## Callers checked

None — docs-only offline study. Zero Rust source files, content JSON files, wire types, or runtime constants were modified.

## Limitations

- Offline arithmetic study only; `cargo test`, GPU suites, and human playtests were not run because zero code or content files changed.
- `N = 3` and `N = 4` rows model projected M2/M3 multi-seat scaling; `origin/main` currently hard-caps active expedition actors to 2 (`Actor::A`, `Actor::B`).
