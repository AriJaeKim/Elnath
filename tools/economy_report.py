#!/usr/bin/env python3
"""Run the historical M3 365-day resident-store cap and sink sensitivity study over economy_sim.

Uses tools/economy_sim.py pre-sink (`sinks=False`) rules and strict faucet/sink
ledger conservation to compare the historical pre-sink baseline
(RUNAWAY_INFLATION:residents) against five concrete resident-store cap,
upkeep/spoilage sink, practice sink, and market tax policies.

Note on model scope:
    The default 5-candidate matrix preserves the historical M3 study
    (including floating-point `daily_spoilage_rate` on C4 over the `sinks=False`
    baseline). Live Rust rules implement `cap_64_spoilage_1250bps_tax_1` using
    integer basis-point spoilage (`tools/economy_sim.py`, `tools/economy_option_b.py`);
    pass `--include-implemented` to include that exact integer-bps policy row.

Usage:
    python -I -B tools/economy_report.py --summary
    python -I -B tools/economy_report.py --include-implemented --summary
    python -I -B tools/economy_report.py --markdown docs/evidence/m3-economy-cap-study.md
    python -I -B tools/economy_report.py --json report.json
"""
from __future__ import annotations

import argparse
from collections import Counter, deque
from dataclasses import asdict, dataclass
import json
import math
from pathlib import Path
import random
import sys
import time

_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)
    try:
        import economy_sim as eco
    finally:
        sys.path.remove(_TOOLS_DIR)
else:
    import economy_sim as eco

DEFAULT_STUDY_DAYS = 365
DEFAULT_PRIMARY_SCENARIO = "crowd64"
DEFAULT_SEED = 42
SENSITIVITY_SEEDS = (7, 42, 99)
SENSITIVITY_SCENARIOS = ("solo", "seats16", "crowd64")

# Thresholds for ranking candidate policies (not gameplay constants).
TARGET_INFLATION_MAX = eco.RUNAWAY_RATIO  # <= 1.15 recent 30-day faucet/sink
TARGET_GINI_MAX = eco.GINI_ALARM  # <= 0.60 matching economy_sim.GINI_ALARM
TARGET_STOCKPILE_MAX_RAW = 100
TARGET_AFFORDABILITY_MIN_PCT = 95.0
STEADY_STATE_BAND = 0.02  # within +/-2% of 1.00 recent 30-day faucet/sink


BPS_DENOM = 10_000


@dataclass(frozen=True)
class Policy:
    """Resident-store cap and sink policy tested over economy_sim rules."""
    id: str
    label: str
    store_cap_raw: int = eco.MAX_SUPPLIES
    stop_gather_at_cap: bool = False
    daily_upkeep_raw: int = 0
    daily_spoilage_rate: float = 0.0
    daily_spoilage_bps: int = 0
    spoilage_buffer_raw: int = 0
    market_tax_raw: int = 0
    practice_spend_every: int = 0
    buy_cost_raw: int = eco.BUY_COST

    def __post_init__(self) -> None:
        if type(self.store_cap_raw) is not int or not 1 <= self.store_cap_raw <= eco.MAX_SUPPLIES:
            raise ValueError(f"store_cap_raw must be an int in 1..{eco.MAX_SUPPLIES}")
        if type(self.stop_gather_at_cap) is not bool:
            raise ValueError("stop_gather_at_cap must be bool")
        for name in ("daily_upkeep_raw", "spoilage_buffer_raw", "market_tax_raw", "practice_spend_every"):
            val = getattr(self, name)
            if type(val) is not int or val < 0:
                raise ValueError(f"{name} must be a non-negative int")
        if type(self.daily_spoilage_bps) is not int or not 0 <= self.daily_spoilage_bps <= BPS_DENOM:
            raise ValueError(f"daily_spoilage_bps must be an int in 0..{BPS_DENOM}")
        if type(self.buy_cost_raw) is not int or not 1 <= self.buy_cost_raw <= eco.INVENTORY_SLOTS:
            raise ValueError(f"buy_cost_raw must be an int in 1..{eco.INVENTORY_SLOTS}")
        if self.market_tax_raw >= self.buy_cost_raw:
            raise ValueError("market_tax_raw must be strictly less than buy_cost_raw")
        if type(self.daily_spoilage_rate) not in (int, float) or not (
            math.isfinite(self.daily_spoilage_rate) and 0.0 <= self.daily_spoilage_rate <= 1.0
        ):
            raise ValueError("daily_spoilage_rate must be a finite float in [0, 1]")
        if self.daily_spoilage_bps > 0 and self.daily_spoilage_rate > 0.0:
            raise ValueError("daily_spoilage_bps and daily_spoilage_rate are mutually exclusive")


BASELINE_POLICY = Policy(
    id="baseline",
    label="Baseline (main: u16 store, free practice, 0 tax)",
)

CANDIDATE_POLICIES: tuple[Policy, ...] = (
    Policy(
        id="cap_32_overflow",
        label="C1: Hard cap 32 raw (overflow composted)",
        store_cap_raw=32,
        stop_gather_at_cap=False,
    ),
    Policy(
        id="cap_48_stop_gather",
        label="C2: Smart cap 48 raw + stop gathering at cap",
        store_cap_raw=48,
        stop_gather_at_cap=True,
    ),
    Policy(
        id="cap_64_upkeep_2_tax_1",
        label="C3: Cap 64 + stop gather + 2 raw/day upkeep + 1-raw stall tax",
        store_cap_raw=64,
        stop_gather_at_cap=True,
        daily_upkeep_raw=2,
        market_tax_raw=1,
    ),
    Policy(
        id="cap_96_spoilage_5pct_tax_1",
        label="C4: Cap 96 + 5%/day spoilage (>16 buffer) + 1-raw stall tax",
        store_cap_raw=96,
        stop_gather_at_cap=False,
        daily_spoilage_rate=0.05,
        spoilage_buffer_raw=16,
        market_tax_raw=1,
    ),
    Policy(
        id="cap_48_practice_sink_tax_1",
        label="C5: Cap 48 + stop gather + practice sink (1/4) + 1-raw stall tax",
        store_cap_raw=48,
        stop_gather_at_cap=True,
        practice_spend_every=4,
        market_tax_raw=1,
    ),
)

IMPLEMENTED_POLICY = Policy(
    id="cap_64_spoilage_1250bps_tax_1",
    label="Implemented Rust rules: Cap 64 + 12.5% integer bps spoilage + 1-raw stall tax",
    store_cap_raw=eco.MAX_RESIDENT_SUPPLIES,
    stop_gather_at_cap=False,
    daily_spoilage_bps=eco.DAILY_SPOILAGE_BPS,
    market_tax_raw=eco.STALL_TAX_RAW,
)

ALL_POLICIES: tuple[Policy, ...] = (BASELINE_POLICY, *CANDIDATE_POLICIES)


class PolicyResident(eco.Resident):
    """Resident with optional gather-stop at store cap and practice counter."""

    def __init__(self, role: str, rng: random.Random) -> None:
        super().__init__(role, rng)
        self.practice_mod = 0

    def choose_with_cap(
        self,
        needs: list[int],
        second: int,
        weather: int,
        shortage: bool,
        gathering: bool,
        friends: int,
        supplies: int,
        can_gather: bool,
    ) -> int:
        if can_gather:
            return self.choose(needs, second, weather, shortage, gathering, friends, supplies)
        scores = [need + bonus for need, bonus in zip(needs, self.base)]
        scores[eco.WORK if supplies else eco.REST] += 8
        if second < eco.MORNING_SECOND:
            pass  # store is full, skip dawn gather bonus
        elif second < eco.DUSK_SECOND:
            scores[eco.WORK] += 14
        elif second < eco.NIGHT_SECOND:
            scores[eco.SOCIALIZE] += 12 + 2 * friends + (eco.GATHERING_SOCIAL_SCORE if gathering else 0)
        else:
            scores[eco.REST] += 24
        if weather == eco.BREEZE:
            scores[eco.EXPLORE] += 3
        elif weather == eco.RAIN:
            scores[eco.EXPLORE] -= 6
            scores[eco.SOCIALIZE] -= 4
            scores[eco.WORK] += 4
            scores[eco.REST] += 4
        elif weather == eco.STORM:
            scores[eco.REST] += 12
            return eco.REST if scores[eco.REST] >= scores[eco.WORK] else eco.WORK
        # Disallow GATHER when store is at cap so residents switch to work/social/explore/rest.
        scores[eco.GATHER] = -10_000
        best = max(scores)
        return 4 - scores[::-1].index(best)

    def run_policy(
        self,
        state: tuple,
        period: int,
        weather: int,
        shortage: bool,
        gathering: bool,
        friends: int,
        supplies: int,
        room: bool,
        headroom: int,
        stop_gather: bool,
    ) -> tuple[int, int, int]:
        """Step one 30-second period respecting optional stop_gather headroom."""
        if not stop_gather or headroom >= eco.AMPLE:
            return self.run(state, period, weather, shortage, gathering, friends, supplies, room)
        needs, goal, active, walk = state
        needs = list(needs)
        second = period * eco.WEATHER_PERIOD_SECONDS
        end = second + eco.WEATHER_PERIOD_SECONDS
        gathers = works = 0
        env = weather, shortage, gathering, friends
        if weather == eco.STORM and eco.OUTDOORS[goal]:
            active = 0
        if not active and not (weather == eco.STORM and not eco.OUTDOORS[goal]):
            chosen = self.choose_with_cap(needs, second, *env, supplies, headroom > 0)
            if chosen != goal:
                goal, walk = chosen, self.walk(goal, chosen)
        while second < end:
            step = min(walk or eco.ACTIVITY_SECONDS - active, end - second)
            second += step
            needs = [min(need + step, eco.NEED_CAP) for need in needs]
            if walk:
                walk -= step
                continue
            active += step
            if active < eco.ACTIVITY_SECONDS:
                break
            active = 0
            needs[goal] = 0
            if goal == eco.GATHER and headroom > 0:
                gathers += 1
                supplies += 1
                headroom -= 1
            elif goal == eco.WORK and supplies:
                works += 1
                supplies -= room
            if weather == eco.STORM or second == end:
                continue
            chosen = self.choose_with_cap(needs, second, *env, supplies, headroom > 0)
            if chosen != goal:
                goal, walk = chosen, self.walk(goal, chosen)
        return self.intern((tuple(needs), goal, active, walk)), gathers, works


class PolicyVillage(eco.Village):
    """Village applying a Policy's store cap, gather-stop, practice sink, and daily drains."""

    def __init__(self, count: int, rng: random.Random, policy: Policy) -> None:
        self.policy = policy
        roles = [
            "smith" if i == 0 or rng.random() < eco.FORGE_SHARE else rng.choice(("potter", "farmer"))
            for i in range(count)
        ]
        self.residents = [PolicyResident(role, rng) for role in roles]
        self.peers = {ware: [r for r in self.residents if r.ware == ware] for ware in ("Blade", "Pot")}
        self.stall = {"Blade": deque(), "Pot": deque()}
        self.extra = rng.choice(("Clay", "Ore", None))
        self.shortage = self.shortage_until = 0
        self.stormy = False

    def store(self, resident: PolicyResident, amount: int, flows: Counter) -> None:
        cap = self.policy.store_cap_raw
        kept = min(amount, max(0, cap - resident.supplies))
        resident.supplies += kept
        flows["supply_overflow"] += amount - kept

    def period(self, period: int, weather: int, now: int, friends: int, flows: Counter) -> None:
        self.advance_events(weather, now)
        shortage = self.shortage > 0
        gathering = bool(friends and period in (5, 6) and weather <= eco.BREEZE and not shortage)
        env = ((((period << 2 | weather) << 1 | shortage) << 1 | gathering) << 1 | bool(friends)) << 4
        cap = self.policy.store_cap_raw
        stop_gather = self.policy.stop_gather_at_cap
        practice_every = self.policy.practice_spend_every
        for resident in self.residents:
            supplies = resident.supplies
            stock = min(supplies, eco.AMPLE)
            room = stock < eco.AMPLE and self.has_turn(resident, now)
            headroom = min(max(0, cap - supplies), eco.AMPLE) if stop_gather else eco.AMPLE
            key = (resident.state << 16) | (env << 4) | (headroom << 4) | (stock << 1) | int(room)
            result = resident.memo.get(key)
            if result is None:
                result = resident.memo[key] = resident.run_policy(
                    resident.states[resident.state],
                    period,
                    weather,
                    shortage,
                    gathering,
                    friends,
                    stock,
                    room,
                    headroom,
                    stop_gather,
                )
            resident.state, gathers, works = result
            if gathers:
                flows["resident_gathered"] += gathers
                self.store(resident, gathers, flows)
                if shortage:
                    self.shortage = max(0, self.shortage - gathers)
            for _ in range(works):
                if not resident.supplies:
                    break
                if self.has_turn(resident, now):
                    self.stock(resident, now, flows)
                else:
                    flows["resident_practice"] += 1
                    if practice_every > 0:
                        resident.practice_mod += 1
                        if resident.practice_mod >= practice_every:
                            resident.practice_mod = 0
                            if resident.supplies > 0:
                                resident.supplies -= 1
                                flows["practice_spent"] += 1
                resident.xp += 1

    def end_of_day_sinks(self, flows: Counter) -> None:
        """Apply deterministic daily workshop upkeep and surplus spoilage."""
        upkeep = self.policy.daily_upkeep_raw
        spoilage_bps = self.policy.daily_spoilage_bps
        spoilage_rate = self.policy.daily_spoilage_rate
        spoilage_buffer = self.policy.spoilage_buffer_raw
        if upkeep == 0 and spoilage_bps == 0 and spoilage_rate == 0.0:
            return
        for resident in self.residents:
            if upkeep > 0 and resident.supplies > 0:
                spent = min(resident.supplies, upkeep)
                resident.supplies -= spent
                flows["upkeep_spent"] += spent
            if spoilage_bps > 0 and resident.supplies > spoilage_buffer:
                excess = resident.supplies - spoilage_buffer
                lost = (excess * spoilage_bps) // BPS_DENOM
                if lost > 0:
                    resident.supplies -= lost
                    flows["spoilage_lost"] += lost
            elif spoilage_rate > 0.0 and resident.supplies > spoilage_buffer:
                excess = resident.supplies - spoilage_buffer
                lost = int(math.floor(excess * spoilage_rate + 1e-12))
                if lost == 0 and excess > 0 and spoilage_rate > 0.0:
                    # Ensure small excess above buffer still decays smoothly when >= 1/rate.
                    lost = 1 if excess * spoilage_rate >= 0.5 else 0
                if lost > 0:
                    resident.supplies -= lost
                    flows["spoilage_lost"] += lost


class PolicyPlayer(eco.Player):
    """Player using policy buy_cost_raw and market_tax_raw on stall purchases."""

    def __init__(self, index: int, village: PolicyVillage, rng: random.Random, policy: Policy) -> None:
        super().__init__(index, village, rng)
        self.policy = policy

    def buy(self, flows: Counter) -> None:
        shelf = max(self.village.stall.values(), key=lambda s: s[-1][0] if s else -1)
        buy_cost = self.policy.buy_cost_raw
        tax = self.policy.market_tax_raw
        if not shelf or self.carried() + buy_cost > eco.INVENTORY_SLOTS:
            return
        while sum(self.raw.values()) < buy_cost:
            if not self.gather("Reed", flows):
                return
        _, seller, piece_quality = shelf.pop()
        for _ in range(buy_cost):
            self.raw[max(sorted(self.raw), key=self.raw.__getitem__)] -= 1
        seller_receives = buy_cost - tax
        if seller_receives > 0:
            self.village.store(seller, seller_receives, flows)
        if tax > 0:
            flows["market_tax_burned"] += tax
        self.pieces.append((seller.ware, piece_quality, False))
        flows["purchases"] += 1


def policy_ledger(flows: Counter, policy: Policy) -> tuple[dict, dict, dict]:
    """Exact raw-unit conservation ledger across players, residents, and total economy."""
    f = flows
    sale_paid = f["purchases"] * policy.buy_cost_raw * eco.RAW_VALUE
    tax_burned = f["market_tax_burned"] * eco.RAW_VALUE
    sale_received = sale_paid - tax_burned
    piece = f["purchases"] * eco.CRAFTED_VALUE
    destroyed = {
        "barter_fee": f["barters"] * (eco.BARTER_COST - 1) * eco.RAW_VALUE,
        "boost_doses": f["doses"] * eco.CRAFTED_VALUE,
        "commissions": f["commissions"] * eco.CRAFTED_VALUE,
        "crafted_gifts": f["crafted_gifts"] * eco.CRAFTED_VALUE,
        "stall_discards": f["stall_discarded"] * eco.CRAFTED_VALUE,
        "store_overflow": f["supply_overflow"] * eco.RAW_VALUE,
        "workshop_upkeep": f["upkeep_spent"] * eco.RAW_VALUE,
        "store_spoilage": f["spoilage_lost"] * eco.RAW_VALUE,
        "practice_materials": f["practice_spent"] * eco.RAW_VALUE,
        "market_tax": tax_burned,
    }
    created = {
        "player_gathering": f["player_gathered"] * eco.RAW_VALUE,
        "resident_gathering": f["resident_gathered"] * eco.RAW_VALUE,
        "resident_labour": f["resident_made"] * (eco.CRAFTED_VALUE - eco.RAW_VALUE),
        "player_help": f["help"] * eco.RAW_VALUE,
    }
    player_destroyed = (
        destroyed["barter_fee"]
        + destroyed["boost_doses"]
        + destroyed["commissions"]
        + destroyed["crafted_gifts"]
    )
    resident_destroyed = (
        destroyed["stall_discards"]
        + destroyed["store_overflow"]
        + destroyed["workshop_upkeep"]
        + destroyed["store_spoilage"]
        + destroyed["practice_materials"]
    )
    relief = f["relief_gifts"] * eco.RAW_VALUE
    sides = {
        "players": (
            created["player_gathering"] + piece,
            player_destroyed + sale_paid + relief,
        ),
        "residents": (
            created["resident_gathering"]
            + created["resident_labour"]
            + created["player_help"]
            + sale_received
            + relief,
            resident_destroyed + piece,
        ),
        "all": (sum(created.values()), sum(destroyed.values())),
    }
    return created, destroyed, sides


def find_flags_policy(row: dict, config: eco.Config, policy: Policy) -> list[str]:
    """Alarms matching economy_sim.py, using policy.store_cap_raw for the cap alarm."""
    return eco.find_flags(row, config, supply_cap=policy.store_cap_raw)


def policy_snapshot(
    day: int,
    config: eco.Config,
    policy: Policy,
    flows: Counter,
    earlier: Counter,
    fills: deque,
    villages: list[PolicyVillage],
    players: list[PolicyPlayer],
) -> dict:
    created, destroyed, sides = policy_ledger(flows, policy)
    held_players = [p.value() for p in players]
    residents = [r for village in villages for r in village.residents]
    listed = Counter(maker for v in villages for shelf in v.stall.values() for _, maker, _ in shelf)
    held_residents = [r.supplies * eco.RAW_VALUE + listed[r] * eco.CRAFTED_VALUE for r in residents]
    holdings = {"players": held_players, "residents": held_residents, "all": held_players + held_residents}
    window = Counter({key: flows[key] - earlier[key] for key in flows})
    recent = policy_ledger(window, policy)[2]
    window_days = min(day, eco.WINDOW_DAYS)

    economy = {}
    for name, (faucet, sink) in sides.items():
        held = sum(holdings[name])
        if faucet - sink != held:
            raise eco.LedgerError(
                f"policy {policy.id} day {day}: {name} should hold {faucet - sink} raw and hold {held}"
            )
        into, out = recent[name]
        economy[name] = {
            "faucet_raw": faucet,
            "sink_raw": sink,
            "net_raw": faucet - sink,
            "faucet_to_sink": eco.ratio(faucet, sink),
            "recent_net_raw_per_day": round((into - out) / window_days, 2),
            "recent_faucet_to_sink": eco.ratio(into, out),
            "gini": round(eco.gini(holdings[name]), 4),
        }

    made, sold, discarded = (window[k] for k in ("resident_made", "purchases", "stall_discarded"))
    fill = sum(fills) / len(fills)
    spread = max(
        (max(r.made for r in peers) - min(r.made for r in peers) for v in villages for peers in v.peers.values() if peers),
        default=0,
    )
    stall = {
        "recent_mean_fill": round(fill, 2),
        "slots": 2 * eco.SLOTS_PER_KIND,
        "recent_made_per_day": round(made / window_days, 2),
        "recent_sold_per_day": round(sold / window_days, 2),
        "recent_discarded_per_day": round(discarded / window_days, 2),
        "practice_share": eco.share(
            flows["resident_practice"], flows["resident_practice"] + flows["resident_made"]
        ),
        "largest_maker_gap": spread,
        "state": eco.shelf_state(made, sold, discarded, fill),
    }
    tiers = {
        maker: eco.upper_tiers(flows, maker) | {"recent_upper_share": eco.upper_tiers(window, maker)["upper_share"]}
        for maker in ("player", "resident")
    }
    stores = [r.supplies for r in residents]
    p_count = max(1, len(players))
    affordability = {
        "player_craft_cost_raw": eco.RECIPE_INPUTS * eco.RAW_VALUE,
        "stall_buy_cost_raw": policy.buy_cost_raw * eco.RAW_VALUE,
        "player_crafted_per_day": round(flows["player_made"] / (day * p_count), 4) if players else 0.0,
        "player_purchases_per_day": round(flows["purchases"] / (day * p_count), 4) if players else 0.0,
        "player_commissions_per_day": round(flows["commissions"] / (day * p_count), 4) if players else 0.0,
    }
    row = {
        "day": day,
        "economy": economy,
        "tiers": tiers,
        "stall": stall,
        "largest_store": max(stores),
        "mean_store": round(sum(stores) / len(stores), 2),
        "affordability": affordability,
        "created_raw": created,
        "destroyed_raw": destroyed,
        "flows": {key: flows[key] for key in sorted(flows)},
    }
    row["flags"] = find_flags_policy(row, config, policy)
    return row


def simulate_policy(config: eco.Config, policy: Policy) -> dict:
    """Run one deterministic multi-day simulation under `policy`."""
    rng = random.Random(config.seed)
    sizes = [
        min(eco.VILLAGE_RESIDENTS, config.residents - at)
        for at in range(0, config.residents, eco.VILLAGE_RESIDENTS)
    ]
    villages = [PolicyVillage(size, random.Random(rng.getrandbits(64)), policy) for size in sizes]
    players = [
        PolicyPlayer(i, villages[i % len(villages)], random.Random(rng.getrandbits(64)), policy)
        for i in range(config.players)
    ]
    flows: Counter = Counter()
    for key in (
        "player_gathered",
        "player_made",
        "barters",
        "doses",
        "commissions",
        "crafted_gifts",
        "relief_gifts",
        "help",
        "purchases",
        "trust_earned",
        "trust_wasted",
        "resident_gathered",
        "resident_made",
        "resident_practice",
        "stall_discarded",
        "supply_overflow",
        "upkeep_spent",
        "spoilage_lost",
        "practice_spent",
        "market_tax_burned",
        *(f"{maker}_tier{grade}" for maker in ("player", "resident") for grade in range(3)),
    ):
        flows[key] = 0

    wanted = eco.report_days(config.days)
    starts = {max(0, day - eco.WINDOW_DAYS) for day in wanted}
    earlier: dict[int, Counter] = {}
    fills: deque = deque(maxlen=eco.WINDOW_DAYS)
    rows = []
    for day in range(config.days):
        if day in starts:
            earlier[day] = flows.copy()
        for period, weather in enumerate(eco.day_weather(config.seed, day)):
            for village in villages:
                friends = min(3, len(village.residents) - 1) if day >= eco.FRIENDS_AFTER_DAYS else 0
                village.period(period, weather, day * eco.PERIODS + period, friends, flows)
        for offset in range(len(players)):
            players[(day + offset) % len(players)].visit(day, config.play_seconds, config.buy_chance, flows)
        for village in villages:
            village.end_of_day_sinks(flows)
        fills.append(sum(len(shelf) for v in villages for shelf in v.stall.values()) / len(villages))
        if day + 1 in wanted:
            rows.append(
                policy_snapshot(
                    day + 1,
                    config,
                    policy,
                    flows,
                    earlier[max(0, day + 1 - eco.WINDOW_DAYS)],
                    fills,
                    villages,
                    players,
                )
            )
    return {
        "policy": asdict(policy),
        "config": asdict(config),
        "unit": "raw",
        "villages": len(villages),
        "horizons": rows,
    }


def _summarize_final(report: dict, baseline_final: dict | None = None) -> dict:
    final = report["horizons"][-1]
    res = final["economy"]["residents"]
    ply = final["economy"]["players"]
    all_econ = final["economy"]["all"]
    aff = final["affordability"]
    stall = final["stall"]
    dest = final["destroyed_raw"]

    base_throughput = None
    if baseline_final is not None:
        base_aff = baseline_final["affordability"]
        base_throughput = base_aff["player_crafted_per_day"] + base_aff["player_purchases_per_day"]
    cur_throughput = aff["player_crafted_per_day"] + aff["player_purchases_per_day"]
    if base_throughput and base_throughput > 0:
        affordability_pct = round(
            100.0
            * (cur_throughput / base_throughput)
            * (baseline_final["affordability"]["stall_buy_cost_raw"] / aff["stall_buy_cost_raw"]),
            1,
        )
    else:
        affordability_pct = 100.0

    inflation_ok = (
        res["recent_faucet_to_sink"] is not None
        and res["recent_faucet_to_sink"] <= TARGET_INFLATION_MAX
        and "RUNAWAY_INFLATION:residents" not in final["flags"]
        and "RUNAWAY_DEFLATION:residents" not in final["flags"]
    )
    stall_ok = stall["state"] == "balanced"
    gini_ok = res["gini"] <= TARGET_GINI_MAX and all_econ["gini"] <= eco.GINI_ALARM
    stockpile_ok = final["largest_store"] <= TARGET_STOCKPILE_MAX_RAW
    affordability_ok = affordability_pct >= TARGET_AFFORDABILITY_MIN_PCT
    passes_all = inflation_ok and stall_ok and gini_ok and stockpile_ok and affordability_ok

    return {
        "policy_id": report["policy"]["id"],
        "label": report["policy"]["label"],
        "day": final["day"],
        "resident_net_raw": res["net_raw"],
        "resident_stockpile_ceiling": final["largest_store"],
        "resident_mean_store": final["mean_store"],
        "resident_faucet_to_sink": res["faucet_to_sink"],
        "resident_recent_faucet_to_sink": res["recent_faucet_to_sink"],
        "resident_recent_net_per_day": res["recent_net_raw_per_day"],
        "resident_gini": res["gini"],
        "player_gini": ply["gini"],
        "all_gini": all_econ["gini"],
        "player_recent_faucet_to_sink": ply["recent_faucet_to_sink"],
        "player_crafted_per_day": aff["player_crafted_per_day"],
        "player_purchases_per_day": aff["player_purchases_per_day"],
        "stall_buy_cost_raw": aff["stall_buy_cost_raw"],
        "affordability_pct": affordability_pct,
        "stall_mean_fill": stall["recent_mean_fill"],
        "stall_slots": stall["slots"],
        "stall_state": stall["state"],
        "resident_upper_tier_share": final["tiers"]["resident"]["recent_upper_share"],
        "sinks_raw": {
            "stall_discards": dest["stall_discards"],
            "store_overflow": dest["store_overflow"],
            "workshop_upkeep": dest["workshop_upkeep"],
            "store_spoilage": dest["store_spoilage"],
            "practice_materials": dest["practice_materials"],
            "market_tax": dest["market_tax"],
        },
        "flags": final["flags"],
        "gates": {
            "inflation_controlled": inflation_ok,
            "stall_balanced": stall_ok,
            "gini_healthy": gini_ok,
            "stockpile_bounded": stockpile_ok,
            "affordability_preserved": affordability_ok,
            "passes_all": passes_all,
        },
    }


def _select_recommendation(summaries: list[dict], days: int) -> dict:
    """Rank policies that pass every gate, preferring low overflow waste & balanced equilibrium."""
    base = summaries[0]
    candidates = [s for s in summaries if s["policy_id"] != "baseline"]
    passing = [s for s in candidates if s["gates"]["passes_all"]]
    pool = passing or candidates

    def score(row: dict) -> tuple:
        # Prefer passing all gates, sitting inside the +/-2% steady-state band around 1.00,
        # minimizing silent store_overflow waste, keeping Gini low, and preserving affordability.
        rate = row["resident_recent_faucet_to_sink"]
        inflation_dist = abs((rate if rate is not None else 99.0) - 1.0)
        outside_steady_band = 0 if inflation_dist <= STEADY_STATE_BAND else 1
        overflow_waste = row["sinks_raw"]["store_overflow"]
        return (
            0 if row["gates"]["passes_all"] else 1,
            outside_steady_band,
            overflow_waste,
            round(inflation_dist, 4),
            row["resident_gini"],
            -row["affordability_pct"],
            row["policy_id"],
        )

    best = min(pool, key=score)
    window_days = min(days, eco.WINDOW_DAYS)
    day_word = "day" if days == 1 else "days"
    passes_all = best["gates"]["passes_all"]
    if passes_all:
        base_ratio = base["resident_recent_faucet_to_sink"]
        base_ratio_text = "n/a" if base_ratio is None else str(base_ratio)
        if "RUNAWAY_INFLATION:residents" in base["flags"]:
            inflation_clause = (
                f"eliminates RUNAWAY_INFLATION:residents "
                f"({window_days}d faucet/sink {best['resident_recent_faucet_to_sink']} vs baseline {base_ratio_text})"
            )
        else:
            inflation_clause = (
                f"keeps resident {window_days}d faucet/sink within target "
                f"({best['resident_recent_faucet_to_sink']} vs baseline {base_ratio_text})"
            )
        rationale = (
            f"{best['policy_id']} passes all gates over {days} {day_word}: {inflation_clause}, "
            f"caps resident stockpile at {best['resident_stockpile_ceiling']} raw "
            f"(mean {best['resident_mean_store']}), keeps resident Gini at {best['resident_gini']}, "
            f"holds store overflow to {best['sinks_raw']['store_overflow']} raw over {days} {day_word}, "
            f"and preserves {best['affordability_pct']}% player crafting/buying affordability "
            f"with a {best['stall_state']} stall ({best['stall_mean_fill']}/{best['stall_slots']} slots)."
        )
    else:
        failed_gates = [
            gate for gate, ok in best["gates"].items() if gate != "passes_all" and not ok
        ]
        rate_text = "n/a" if best["resident_recent_faucet_to_sink"] is None else str(best["resident_recent_faucet_to_sink"])
        rationale = (
            f"No candidate passes all gates over {days} {day_word}. Closest candidate is {best['policy_id']}, "
            f"which failed gates [{', '.join(failed_gates)}] "
            f"({window_days}d faucet/sink {rate_text}, "
            f"max/mean store {best['resident_stockpile_ceiling']}/{best['resident_mean_store']} raw, "
            f"resident Gini {best['resident_gini']}, stall {best['stall_state']}, "
            f"overflow {best['sinks_raw']['store_overflow']} raw over {days} {day_word})."
        )
    return {
        "recommended_policy_id": best["policy_id"],
        "recommended_label": best["label"],
        "passes_all_gates": passes_all,
        "rationale": rationale,
    }


def run_study(
    *,
    days: int = DEFAULT_STUDY_DAYS,
    seed: int = DEFAULT_SEED,
    scenario: str = DEFAULT_PRIMARY_SCENARIO,
    policies: tuple[Policy, ...] = ALL_POLICIES,
    include_sensitivity: bool = True,
    include_implemented: bool = False,
) -> dict:
    """Run the full deterministic policy comparison matrix and cross-checks."""
    if scenario not in eco.SCENARIOS:
        raise ValueError(f"Unknown scenario {scenario!r}; expected one of {sorted(eco.SCENARIOS)}")
    if include_implemented and all(p.id != IMPLEMENTED_POLICY.id for p in policies):
        policies = (*policies, IMPLEMENTED_POLICY)
    t0 = time.perf_counter()
    players, residents = eco.SCENARIOS[scenario]
    primary_cfg = eco.Config(days=days, players=players, residents=residents, seed=seed, sinks=False)

    reports = [simulate_policy(primary_cfg, p) for p in policies]
    baseline_final = reports[0]["horizons"][-1]
    summaries = [_summarize_final(r, baseline_final) for r in reports]
    recommendation = _select_recommendation(summaries, days)

    scenario_checks = []
    seed_checks = []
    if include_sensitivity:
        rec_policy = next(p for p in policies if p.id == recommendation["recommended_policy_id"])
        primary_base_summary = summaries[0]
        primary_rec_summary = next(s for s in summaries if s["policy_id"] == rec_policy.id)
        for sc_name in SENSITIVITY_SCENARIOS:
            sc_p, sc_r = eco.SCENARIOS[sc_name]
            if sc_name == scenario:
                base_sum, rec_sum = primary_base_summary, primary_rec_summary
            else:
                sc_cfg = eco.Config(days=days, players=sc_p, residents=sc_r, seed=seed, sinks=False)
                base_r = simulate_policy(sc_cfg, BASELINE_POLICY)
                rec_r = simulate_policy(sc_cfg, rec_policy)
                base_sum = _summarize_final(base_r, base_r["horizons"][-1])
                rec_sum = _summarize_final(rec_r, base_r["horizons"][-1])
            scenario_checks.append({
                "scenario": sc_name,
                "players": sc_p,
                "residents": sc_r,
                "baseline": base_sum,
                "recommended": rec_sum,
            })
        for check_seed in SENSITIVITY_SEEDS:
            if check_seed == seed:
                base_sum, rec_sum = primary_base_summary, primary_rec_summary
            else:
                sd_cfg = eco.Config(days=days, players=players, residents=residents, seed=check_seed, sinks=False)
                base_r = simulate_policy(sd_cfg, BASELINE_POLICY)
                rec_r = simulate_policy(sd_cfg, rec_policy)
                base_sum = _summarize_final(base_r, base_r["horizons"][-1])
                rec_sum = _summarize_final(rec_r, base_r["horizons"][-1])
            seed_checks.append({
                "seed": check_seed,
                "baseline": base_sum,
                "recommended": rec_sum,
            })

    elapsed_s = round(time.perf_counter() - t0, 3)
    return {
        "study": f"M3 {days}-Day Economy Resident-Store Cap & Sink Sensitivity Study",
        "primary_config": asdict(primary_cfg),
        "primary_scenario": scenario,
        "unit": "raw",
        "elapsed_seconds": elapsed_s,
        "policies": [asdict(p) for p in policies],
        "matrix": summaries,
        "recommendation": recommendation,
        "scenario_sensitivity": scenario_checks,
        "seed_sensitivity": seed_checks,
    }


def render_markdown(study: dict) -> str:
    """Render the study into a crisp decision document with Markdown tables and embedded JSON."""
    cfg = study["primary_config"]
    days = cfg["days"]
    window_days = min(days, eco.WINDOW_DAYS)
    day_word = "day" if days == 1 else "days"
    rec = study["recommendation"]
    rows = study["matrix"]
    base = rows[0]
    candidates = rows[1:]
    base_flags_text = ", ".join(base["flags"]) or "none"
    base_ratio_text = "n/a" if base["resident_recent_faucet_to_sink"] is None else str(base["resident_recent_faucet_to_sink"])

    if rec["passes_all_gates"]:
        rec_line = f"- **Top recommendation:** **`{rec['recommended_policy_id']}`** - {rec['recommended_label']}."
    else:
        rec_line = (
            f"- **Top recommendation:** **None** (no candidate passed all gates over {days} {day_word}; "
            f"closest is `{rec['recommended_policy_id']}` - {rec['recommended_label']})."
        )

    lines: list[str] = [
        f"# {study['study']}",
        "",
        "Historical M3 pre-sink (`sinks=False`) sensitivity study generated by `tools/economy_report.py` over `tools/economy_sim.py` rules.",
        "Elnath has no currency yet, so all values are in **raw-material units** (`1 raw = 1`, `1 crafted piece = 2 raw`, default stall `BUY_COST = 3 raw`).",
        "Every run enforces strict per-side raw conservation (`faucet - sink == held`; any discrepancy raises `LedgerError`).",
        "",
        "## Decision Summary",
        "",
        f"- **Primary matrix:** `{study['primary_scenario']}` (`{cfg['players']}` players, `{cfg['residents']}` residents, `{days}` {day_word}, seed `{cfg['seed']}`).",
        f"- **Baseline status:** Day `{days}` residents hold `{base['resident_net_raw']:,}` raw (peak single store `{base['resident_stockpile_ceiling']:,}` raw), {window_days}-day faucet/sink `{base_ratio_text}`, flags `{base_flags_text}`.",
        rec_line,
        f"- **Why:** {rec['rationale']}",
        "",
        f"## Candidate Policy Matrix (Day {days})",
        "",
        eco.markdown_table(
            [
                "Policy",
                "Store Cap",
                "Stockpile Ceiling (Max / Mean)",
                "Resident Net Raw",
                f"{window_days}d Faucet/Sink (Res)",
                "Gini (Res / All)",
                "Player Crafted/d",
                "Player Buys/d",
                "Affordability",
                "Stall Fill",
                "Flags",
            ],
            [
                [
                    f"`{r['policy_id']}`",
                    next(p["store_cap_raw"] for p in study["policies"] if p["id"] == r["policy_id"]),
                    f"{r['resident_stockpile_ceiling']:,} / {r['resident_mean_store']}",
                    f"{r['resident_net_raw']:,}",
                    r["resident_recent_faucet_to_sink"],
                    f"{r['resident_gini']} / {r['all_gini']}",
                    r["player_crafted_per_day"],
                    r["player_purchases_per_day"],
                    f"{r['affordability_pct']}%",
                    f"{r['stall_mean_fill']}/{r['stall_slots']} ({r['stall_state']})",
                    ", ".join(r["flags"]) or "none",
                ]
                for r in rows
            ],
        ),
        "",
        f"## Sink Breakdown ({days}-Day Cumulative Raw Units Destroyed)",
        "",
        eco.markdown_table(
            [
                "Policy",
                "Stall Discards",
                "Store Overflow",
                "Workshop Upkeep",
                "Store Spoilage",
                "Practice Materials",
                "Market Tax",
                "Res Upper-Tier Share",
            ],
            [
                [
                    f"`{r['policy_id']}`",
                    f"{r['sinks_raw']['stall_discards']:,}",
                    f"{r['sinks_raw']['store_overflow']:,}",
                    f"{r['sinks_raw']['workshop_upkeep']:,}",
                    f"{r['sinks_raw']['store_spoilage']:,}",
                    f"{r['sinks_raw']['practice_materials']:,}",
                    f"{r['sinks_raw']['market_tax']:,}",
                    r["resident_upper_tier_share"],
                ]
                for r in rows
            ],
        ),
    ]

    if study["scenario_sensitivity"]:
        lines += [
            "",
            f"## Population Scale Check (`{rec['recommended_policy_id']}` vs Baseline, Day {days}, Seed {cfg['seed']})",
            "",
            eco.markdown_table(
                [
                    "Scenario",
                    "Baseline Net Raw",
                    f"Baseline {window_days}d Ratio",
                    "Rec Net Raw",
                    "Rec Max/Mean Store",
                    f"Rec {window_days}d Ratio",
                    "Rec Gini (Res)",
                    "Affordability",
                    "Rec Flags",
                ],
                [
                    [
                        f"`{s['scenario']}` ({s['players']}p/{s['residents']}r)",
                        f"{s['baseline']['resident_net_raw']:,}",
                        s["baseline"]["resident_recent_faucet_to_sink"],
                        f"{s['recommended']['resident_net_raw']:,}",
                        f"{s['recommended']['resident_stockpile_ceiling']} / {s['recommended']['resident_mean_store']}",
                        s["recommended"]["resident_recent_faucet_to_sink"],
                        s["recommended"]["resident_gini"],
                        f"{s['recommended']['affordability_pct']}%",
                        ", ".join(s["recommended"]["flags"]) or "none",
                    ]
                    for s in study["scenario_sensitivity"]
                ],
            ),
        ]

    if study["seed_sensitivity"]:
        lines += [
            "",
            f"## Multi-Seed Stability Check (`{rec['recommended_policy_id']}` vs Baseline, `{study['primary_scenario']}`, Day {days})",
            "",
            eco.markdown_table(
                [
                    "Seed",
                    "Baseline Net Raw",
                    f"Baseline {window_days}d Ratio",
                    "Rec Net Raw",
                    "Rec Max/Mean Store",
                    f"Rec {window_days}d Ratio",
                    "Rec Gini (Res)",
                    "Affordability",
                    "Rec Flags",
                ],
                [
                    [
                        s["seed"],
                        f"{s['baseline']['resident_net_raw']:,}",
                        s["baseline"]["resident_recent_faucet_to_sink"],
                        f"{s['recommended']['resident_net_raw']:,}",
                        f"{s['recommended']['resident_stockpile_ceiling']} / {s['recommended']['resident_mean_store']}",
                        s["recommended"]["resident_recent_faucet_to_sink"],
                        s["recommended"]["resident_gini"],
                        f"{s['recommended']['affordability_pct']}%",
                        ", ".join(s["recommended"]["flags"]) or "none",
                    ]
                    for s in study["seed_sensitivity"]
                ],
            ),
        ]

    cleared_inflation = sum("RUNAWAY_INFLATION:residents" not in r["flags"] for r in candidates)
    passed_all_count = sum(r["gates"]["passes_all"] for r in candidates)
    tier_flagged = sum("TIER_INFLATION:resident" in r["flags"] for r in candidates)
    gate_summary = (
        f"{cleared_inflation}/{len(candidates)} candidate policies cleared `RUNAWAY_INFLATION:residents` "
        f"and {passed_all_count}/{len(candidates)} passed all gates over {days} {day_word}."
    )
    if tier_flagged:
        gate_summary += (
            f" `TIER_INFLATION:resident` remains on {tier_flagged}/{len(candidates)} candidates because "
            "resident craft XP still rises from practice and stall work; addressing upper-tier saturation "
            "is a separate XP-curve or tier-cap decision."
        )

    has_implemented = any(p["id"] == IMPLEMENTED_POLICY.id for p in study["policies"])
    rust_rules_note = (
        "- **Rust rules:** Ariel chose `cap_64_spoilage_1250bps_tax_1`, included above using exact integer basis-point spoilage matching `crates/elnath_sim/src/routine.rs`, `tools/economy_sim.py`, and `tools/economy_option_b.py`. The baseline row models the pre-sink (`sinks=False`) rules before that choice."
        if has_implemented
        else "- **Rust rules:** Ariel chose `cap_64_spoilage_1250bps_tax_1`, which is omitted from the default historical M3 matrix (pass `--include-implemented` to add it, or use `tools/economy_sim.py` / `tools/economy_option_b.py`). `crates/elnath_sim/src/routine.rs` implements it with integer basis-point spoilage; the baseline row models the pre-sink (`sinks=False`) rules before that choice."
    )

    lines += [
        "",
        "## Implementation Notes & Open Product Decisions",
        "",
        f"- **Gate outcomes ({days} {day_word}):** {gate_summary}",
        rust_rules_note,
        "- **Limitations:** Historical M3 forecast model with assumed player habits (`play_seconds=120`, `buy_chance=0.5`, float `daily_spoilage_rate` on `C4`); no player-to-player currency market or price discovery yet.",
        "",
        "## Machine-Readable JSON Summary",
        "",
        "```json",
        json.dumps(
            {
                "primary_config": study["primary_config"],
                "primary_scenario": study["primary_scenario"],
                "recommendation": study["recommendation"],
                "matrix": study["matrix"],
            },
            indent=2,
        ),
        "```",
        "",
    ]
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__,
        allow_abbrev=False,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument("--days", type=int, default=DEFAULT_STUDY_DAYS)
    parser.add_argument("--seed", type=int, default=DEFAULT_SEED)
    parser.add_argument("--scenario", choices=sorted(eco.SCENARIOS), default=DEFAULT_PRIMARY_SCENARIO)
    parser.add_argument("--no-sensitivity", action="store_true", help="skip cross-scenario and multi-seed tables")
    parser.add_argument(
        "--include-implemented",
        action="store_true",
        help="append the live Rust cap_64_spoilage_1250bps_tax_1 integer-bps policy row",
    )
    parser.add_argument("--summary", action="store_true", help="print Markdown report to stdout")
    parser.add_argument("--markdown", type=Path, metavar="FILE", help="write Markdown report to FILE")
    parser.add_argument("--json", type=Path, metavar="FILE", help="write full JSON study to FILE")
    parser.add_argument("--overwrite", action="store_true", help="allow replacing existing output files")
    args = parser.parse_args(argv)

    try:
        study = run_study(
            days=args.days,
            seed=args.seed,
            scenario=args.scenario,
            include_sensitivity=not args.no_sensitivity,
            include_implemented=args.include_implemented,
        )
        md_text = render_markdown(study)
        outputs: list[tuple[Path, str]] = []
        if args.markdown is not None:
            outputs.append((args.markdown, md_text))
        if args.json is not None:
            outputs.append((args.json, json.dumps(study, indent=2) + "\n"))
        for path, _ in outputs:
            eco.validate_export_path(path, overwrite=args.overwrite)
        for path, text in outputs:
            eco.write_text_export(path, text, overwrite=args.overwrite, create_parents=True)
    except (OSError, ValueError, eco.LedgerError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 2

    if args.summary or (args.markdown is None and args.json is None):
        sys.stdout.write(md_text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
