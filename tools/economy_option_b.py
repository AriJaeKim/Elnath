#!/usr/bin/env python3
"""Evaluate Option B active daily sink and stall tax candidates for Elnath.

Imports rules and actors from ``tools/economy_sim.py`` without modifying it,
and evaluates bounded resident stores with integer-only daily spoilage, flat
workshop upkeep, and a raw-material stall tax over 365-day and 1,000-day
horizons across ``solo``, ``seats16``, and ``crowd64`` on seeds 7, 42, and 99.

All state transitions use pure integer arithmetic (basis points over 10,000) so
the winning parameters map directly to deterministic Rust fixed-tick equations.
"""
import argparse
from collections import Counter, deque
import csv
from dataclasses import asdict, dataclass
import io
import json
from pathlib import Path
import random
import sys

_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)
import economy_sim as eco  # noqa: E402

BPS_DENOM = 10_000
DEFAULT_HORIZONS = (365, 1_000)
DEFAULT_SEEDS = (7, 42, 99)
DEFAULT_SCENARIOS = ("solo", "seats16", "crowd64")

# Acceptance gates locked for Option B tuning.
MAX_FAUCET_TO_SINK = 1.05
MAX_RESIDENT_GINI = 0.30
MIN_AFFORDABILITY = 1.0


@dataclass(frozen=True)
class OptionBPolicy:
    """Integer-only Option B resident store cap, daily sink, and stall tax."""

    name: str
    supply_cap: int
    spoilage_bps: int = 0
    upkeep_raw: int = 0
    stall_tax_raw: int = 0

    def __post_init__(self):
        if not isinstance(self.name, str) or not self.name.strip():
            raise ValueError("name must be a non-empty string")
        bounds = (
            ("supply_cap", eco.AMPLE, eco.MAX_SUPPLIES),
            ("spoilage_bps", 0, BPS_DENOM),
            ("upkeep_raw", 0, eco.MAX_SUPPLIES),
            ("stall_tax_raw", 0, eco.BUY_COST - 1),
        )
        for field, low, high in bounds:
            value = getattr(self, field)
            if type(value) is not int or not low <= value <= high:
                raise ValueError(f"{field} must be a whole number from {low} to {high}")

    @property
    def seller_net_raw(self) -> int:
        """Raw units credited to the resident seller on each stall purchase."""
        return eco.BUY_COST - self.stall_tax_raw

    @property
    def exact_shift(self) -> int | None:
        """Right-shift k when spoilage_bps / 10_000 == 1 / 2^k, else None."""
        if self.spoilage_bps <= 0 or BPS_DENOM % self.spoilage_bps != 0:
            return None
        divisor = BPS_DENOM // self.spoilage_bps
        if divisor > 0 and (divisor & (divisor - 1)) == 0:
            return divisor.bit_length() - 1
        return None


# Unbounded baseline matching economy_sim.py (for parity and before/after diffs).
BASELINE_POLICY = OptionBPolicy(
    name="baseline_unbounded",
    supply_cap=eco.MAX_SUPPLIES,
    spoilage_bps=0,
    upkeep_raw=0,
    stall_tax_raw=0,
)

# Named Option B candidates plus integer-basis-point equivalents.
CANDIDATES: tuple[OptionBPolicy, ...] = (
    OptionBPolicy(
        name="cap_96_spoilage_5pct_tax_1",
        supply_cap=96,
        spoilage_bps=500,
        upkeep_raw=0,
        stall_tax_raw=1,
    ),
    OptionBPolicy(
        name="cap_64_upkeep_2_tax_1",
        supply_cap=64,
        spoilage_bps=0,
        upkeep_raw=2,
        stall_tax_raw=1,
    ),
    OptionBPolicy(
        name="cap_80_spoilage_3pct_upkeep_1_tax_1",
        supply_cap=80,
        spoilage_bps=300,
        upkeep_raw=1,
        stall_tax_raw=1,
    ),
    OptionBPolicy(
        name="cap_64_spoilage_625bps_tax_1",
        supply_cap=64,
        spoilage_bps=625,
        upkeep_raw=0,
        stall_tax_raw=1,
    ),
    OptionBPolicy(
        name="cap_80_spoilage_750bps_tax_1",
        supply_cap=80,
        spoilage_bps=750,
        upkeep_raw=0,
        stall_tax_raw=1,
    ),
    OptionBPolicy(
        name="cap_80_spoilage_1000bps_tax_1",
        supply_cap=80,
        spoilage_bps=1_000,
        upkeep_raw=0,
        stall_tax_raw=1,
    ),
    OptionBPolicy(
        name="cap_64_spoilage_1250bps_tax_1",
        supply_cap=64,
        spoilage_bps=1_250,
        upkeep_raw=0,
        stall_tax_raw=1,
    ),
)

CANDIDATES_BY_NAME: dict[str, OptionBPolicy] = {c.name: c for c in CANDIDATES}


def store_step(supplies: int, incoming: int, policy: OptionBPolicy) -> tuple[int, int, int]:
    """Add incoming raw units up to ``policy.supply_cap``, returning (after, kept, overflow)."""
    if type(supplies) is not int or supplies < 0:
        raise ValueError("supplies must be a non-negative integer")
    if type(incoming) is not int or incoming < 0:
        raise ValueError("incoming must be a non-negative integer")
    room = max(0, policy.supply_cap - supplies)
    kept = min(incoming, room)
    overflow = incoming - kept
    return supplies + kept, kept, overflow


def daily_sink_step(supplies: int, policy: OptionBPolicy) -> tuple[int, int, int]:
    """Apply one day's integer spoilage then flat upkeep: (after, spoiled, upkeep)."""
    if type(supplies) is not int or supplies < 0:
        raise ValueError("supplies must be a non-negative integer")
    spoiled = (supplies * policy.spoilage_bps) // BPS_DENOM if policy.spoilage_bps else 0
    after_spoilage = supplies - spoiled
    upkeep = min(after_spoilage, policy.upkeep_raw)
    remaining = after_spoilage - upkeep
    return remaining, spoiled, upkeep


class OptionBVillage(eco.Village):
    """Village with Option B capped supply storage and active daily sink."""

    def __init__(self, count: int, rng: random.Random, policy: OptionBPolicy):
        super().__init__(count, rng)
        self.policy = policy

    def store(self, resident, amount, flows):
        after, _, overflow = store_step(resident.supplies, amount, self.policy)
        resident.supplies = after
        flows["supply_overflow"] += overflow

    def apply_daily_sink(self, flows):
        for resident in self.residents:
            if not resident.supplies:
                continue
            after, spoiled, upkeep = daily_sink_step(resident.supplies, self.policy)
            resident.supplies = after
            flows["daily_spoilage"] += spoiled
            flows["daily_upkeep"] += upkeep


class OptionBPlayer(eco.Player):
    """Player tracking craft/buy affordability and applying Option B stall tax."""

    def __init__(self, index: int, village: OptionBVillage, rng: random.Random, policy: OptionBPolicy):
        super().__init__(index, village, rng)
        self.policy = policy

    def buy(self, flows):
        flows["buy_attempts"] += 1
        shelf = max(self.village.stall.values(), key=lambda s: s[-1][0] if s else -1)
        if not shelf:
            flows["buy_blocked_stock"] += 1
            return
        if self.carried() + eco.BUY_COST > eco.INVENTORY_SLOTS:
            flows["buy_blocked_pack"] += 1
            return
        while sum(self.raw.values()) < eco.BUY_COST:
            if not self.gather("Reed", flows):
                flows["buy_blocked_time"] += 1
                return
        _, seller, piece_quality = shelf.pop()
        for _ in range(eco.BUY_COST):
            self.raw[max(sorted(self.raw), key=self.raw.__getitem__)] -= 1
        flows["stall_tax"] += self.policy.stall_tax_raw
        self.village.store(seller, self.policy.seller_net_raw, flows)
        self.pieces.append((seller.ware, piece_quality, False))
        flows["purchases"] += 1
        flows["buy_successes"] += 1

    def visit(self, day, play_seconds, buy_chance, flows):
        self.ticks = play_seconds * eco.TICKS_PER_SECOND
        wants_to_buy = self.rng.random() < buy_chance
        if not play_seconds:
            return
        self.travel_mm += eco.PLAYER_TRAVEL_MM_PER_DAY
        residents = self.village.residents
        self.village.store(residents[(day + self.next_gift) % len(residents)], 1, flows)
        flows["help"] += 1
        if self.village.shortage and self.gather("Reed", flows):
            self.raw["Reed"] -= 1
            self.village.store(residents[day % len(residents)], 1, flows)
            self.earn(day % len(residents), 1 + eco.SHORTAGE_GIFT_TRUST, flows)
            flows["relief_gifts"] += 1
            self.relieve()
        if day % eco.BREW_EVERY_DAYS == eco.BREW_EVERY_DAYS - 1:
            for kind, boost in (("HerbalTonic", "gather_boost"), ("WayfarerRation", "craft_boost")):
                if not getattr(self, boost) and self.craft(kind, flows):
                    self.pieces.pop()
                    setattr(self, boost, eco.DOSE)
                    flows["doses"] += 1
        kind = self.trade
        if kind == "orders":
            kind = eco.daily_order("farmer", day, self.village.shortage > 0)[0]
        flows["craft_attempts"] += 1
        if self.craft(kind, flows):
            flows["craft_successes"] += 1
        self.fill_order(day, flows)
        if wants_to_buy:
            self.buy(flows)
        self.give_away(flows)


def ledger_option_b(flows: Counter):
    """Exact integer raw-unit creation, destruction, and per-side totals."""
    f = flows
    sale_gross = f["purchases"] * eco.BUY_COST
    piece = f["purchases"] * eco.CRAFTED_VALUE
    destroyed = {
        "barter_fee": f["barters"] * (eco.BARTER_COST - 1) * eco.RAW_VALUE,
        "boost_doses": f["doses"] * eco.CRAFTED_VALUE,
        "commissions": f["commissions"] * eco.CRAFTED_VALUE,
        "crafted_gifts": f["crafted_gifts"] * eco.CRAFTED_VALUE,
        "stall_discards": f["stall_discarded"] * eco.CRAFTED_VALUE,
        "store_overflow": f["supply_overflow"] * eco.RAW_VALUE,
        "daily_spoilage": f["daily_spoilage"] * eco.RAW_VALUE,
        "daily_upkeep": f["daily_upkeep"] * eco.RAW_VALUE,
        "stall_tax": f["stall_tax"] * eco.RAW_VALUE,
    }
    created = {
        "player_gathering": f["player_gathered"] * eco.RAW_VALUE,
        "resident_gathering": f["resident_gathered"] * eco.RAW_VALUE,
        "resident_labour": f["resident_made"] * (eco.CRAFTED_VALUE - eco.RAW_VALUE),
        "player_help": f["help"] * eco.RAW_VALUE,
    }
    residents_out = (
        destroyed["stall_discards"]
        + destroyed["store_overflow"]
        + destroyed["daily_spoilage"]
        + destroyed["daily_upkeep"]
        + destroyed["stall_tax"]
    )
    relief = f["relief_gifts"] * eco.RAW_VALUE
    sides = {
        "players": (
            created["player_gathering"] + piece,
            sum(destroyed.values()) - residents_out + sale_gross + relief,
        ),
        "residents": (
            sum(created.values()) - created["player_gathering"] + sale_gross + relief,
            residents_out + piece,
        ),
        "all": (sum(created.values()), sum(destroyed.values())),
    }
    return created, destroyed, sides


def verify_conservation(day: int, flows: Counter, villages, players, policy: OptionBPolicy):
    """Check exact integer conservation across players, residents, and total."""
    created, destroyed, sides = ledger_option_b(flows)
    held_players = [p.value() for p in players]
    residents = [r for v in villages for r in v.residents]
    for resident in residents:
        if type(resident.supplies) is not int or not 0 <= resident.supplies <= policy.supply_cap:
            raise eco.LedgerError(
                f"day {day}: resident supplies {resident.supplies!r} outside [0, {policy.supply_cap}]"
            )
    listed = Counter(maker for v in villages for shelf in v.stall.values() for _, maker, _ in shelf)
    held_residents = [r.supplies * eco.RAW_VALUE + listed[r] * eco.CRAFTED_VALUE for r in residents]
    holdings = {"players": held_players, "residents": held_residents, "all": held_players + held_residents}
    for name, (faucet, sink) in sides.items():
        held = sum(holdings[name])
        if faucet - sink != held:
            raise eco.LedgerError(f"day {day}: {name} should hold {faucet - sink} raw and holds {held}")
    return created, destroyed, sides, holdings, residents


def snapshot_option_b(day, config, policy, flows, earlier, fills, villages, players):
    created, destroyed, sides, holdings, residents = verify_conservation(day, flows, villages, players, policy)
    window = Counter({key: flows[key] - earlier[key] for key in flows})
    recent = ledger_option_b(window)[2]
    window_days = min(day, eco.WINDOW_DAYS)

    economy = {}
    for name, (faucet, sink) in sides.items():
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

    made, sold, discarded = (window[key] for key in ("resident_made", "purchases", "stall_discarded"))
    fill = sum(fills) / len(fills)
    spread = max(
        (max(r.made for r in peers) - min(r.made for r in peers)
         for v in villages for peers in v.peers.values() if peers),
        default=0,
    )
    stall = {
        "recent_mean_fill": round(fill, 2),
        "slots": 2 * eco.SLOTS_PER_KIND,
        "recent_made_per_day": round(made / window_days, 2),
        "recent_sold_per_day": round(sold / window_days, 2),
        "recent_discarded_per_day": round(discarded / window_days, 2),
        "practice_share": eco.share(flows["resident_practice"], flows["resident_practice"] + flows["resident_made"]),
        "largest_maker_gap": spread,
        "state": eco.shelf_state(made, sold, discarded, fill),
    }
    tiers = {
        maker: eco.upper_tiers(flows, maker) | {"recent_upper_share": eco.upper_tiers(window, maker)["upper_share"]}
        for maker in ("player", "resident")
    }
    stores = [r.supplies for r in residents]
    active_sink_raw = destroyed["daily_spoilage"] + destroyed["daily_upkeep"] + destroyed["stall_tax"]
    resident_store_sinks = active_sink_raw + destroyed["store_overflow"]
    craft_attempts = flows["craft_attempts"]
    buy_attempts = flows["buy_attempts"]
    affordability = {
        "craft_attempts": craft_attempts,
        "craft_successes": flows["craft_successes"],
        "craft_rate": round(flows["craft_successes"] / craft_attempts, 4) if craft_attempts else 1.0,
        "buy_attempts": buy_attempts,
        "buy_successes": flows["buy_successes"],
        "buy_rate": round(flows["buy_successes"] / buy_attempts, 4) if buy_attempts else 1.0,
        "buy_blocked_stock": flows["buy_blocked_stock"],
        "buy_blocked_pack": flows["buy_blocked_pack"],
        "buy_blocked_time": flows["buy_blocked_time"],
    }
    row = {
        "day": day,
        "economy": economy,
        "tiers": tiers,
        "stall": stall,
        "affordability": affordability,
        "smallest_store": min(stores),
        "mean_store": round(sum(stores) / len(stores), 2),
        "largest_store": max(stores),
        "active_sink_raw": active_sink_raw,
        "active_sink_share": eco.share(active_sink_raw, resident_store_sinks) if resident_store_sinks else 0.0,
        "created_raw": created,
        "destroyed_raw": destroyed,
        "flows": {key: flows[key] for key in sorted(flows)},
    }
    row["flags"] = find_flags_option_b(row, config, policy)
    return row


def find_flags_option_b(row, config: eco.Config, policy: OptionBPolicy):
    """Alarms matching economy_sim.py, using policy.supply_cap for the cap alarm."""
    flags = []
    for name in ("players", "residents"):
        if name == "players" and not config.players:
            continue
        side = row["economy"][name]
        net, rate = side["recent_net_raw_per_day"], side["recent_faucet_to_sink"]
        if net > 0 and (rate is None or rate > eco.RUNAWAY_RATIO):
            flags.append(f"RUNAWAY_INFLATION:{name}")
        if net < 0 and rate is not None and rate < 1 / eco.RUNAWAY_RATIO:
            flags.append(f"RUNAWAY_DEFLATION:{name}")
        if side["gini"] > eco.GINI_ALARM:
            flags.append(f"WEALTH_CONCENTRATION:{name}")
    for maker, tiers in row["tiers"].items():
        if tiers["recent_upper_share"] > eco.UPPER_TIER_ALARM:
            flags.append(f"TIER_INFLATION:{maker}")
    if row["stall"]["state"] in ("glut", "sold out"):
        flags.append("STALL_" + row["stall"]["state"].upper().replace(" ", "_"))
    if row["largest_store"] == policy.supply_cap:
        flags.append("SUPPLY_CAP_REACHED")
    return flags


def parse_horizons(days: int, horizons: tuple[int, ...] | None = None) -> list[int]:
    if horizons is None:
        base = DEFAULT_HORIZONS
    else:
        base = horizons
    for h in base:
        if type(h) is not int or not 1 <= h <= eco.MAX_DAYS:
            raise ValueError(f"horizon {h!r} must be an int from 1 to {eco.MAX_DAYS}")
    return sorted({h for h in base if h <= days} | {days})


def simulate_option_b(
    config: eco.Config,
    policy: OptionBPolicy,
    *,
    horizons: tuple[int, ...] | None = None,
    check_every_day: bool = False,
):
    """Run one deterministic Option B forecast and check conservation."""
    rng = random.Random(config.seed)
    sizes = [
        min(eco.VILLAGE_RESIDENTS, config.residents - at)
        for at in range(0, config.residents, eco.VILLAGE_RESIDENTS)
    ]
    villages = [OptionBVillage(size, random.Random(rng.getrandbits(64)), policy) for size in sizes]
    players = [
        OptionBPlayer(i, villages[i % len(villages)], random.Random(rng.getrandbits(64)), policy)
        for i in range(config.players)
    ]
    flows = Counter()
    for key in (
        "player_gathered", "player_made", "barters", "doses", "commissions", "crafted_gifts",
        "relief_gifts", "help", "purchases", "trust_earned", "trust_wasted", "resident_gathered",
        "resident_made", "resident_practice", "stall_discarded", "supply_overflow",
        "daily_spoilage", "daily_upkeep", "stall_tax",
        "craft_attempts", "craft_successes", "buy_attempts", "buy_successes",
        "buy_blocked_stock", "buy_blocked_pack", "buy_blocked_time",
        *(f"{maker}_tier{grade}" for maker in ("player", "resident") for grade in range(3)),
    ):
        flows[key] = 0

    wanted = parse_horizons(config.days, horizons)
    starts = {max(0, day - eco.WINDOW_DAYS) for day in wanted}
    earlier = {}
    fills = deque(maxlen=eco.WINDOW_DAYS)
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
            village.apply_daily_sink(flows)
        fills.append(sum(len(shelf) for v in villages for shelf in v.stall.values()) / len(villages))
        if check_every_day:
            verify_conservation(day + 1, flows, villages, players, policy)
        if day + 1 in wanted:
            rows.append(
                snapshot_option_b(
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


def evaluate_policy(
    policy: OptionBPolicy,
    *,
    scenarios: tuple[str, ...] = DEFAULT_SCENARIOS,
    seeds: tuple[int, ...] = DEFAULT_SEEDS,
    horizons: tuple[int, ...] = DEFAULT_HORIZONS,
):
    """Evaluate one Option B policy over all requested scenarios, seeds, and horizons."""
    max_days = max(horizons)
    runs = []
    worst_by_horizon: dict[int, dict] = {}
    for h in horizons:
        worst_by_horizon[h] = {
            "max_resident_faucet_to_sink": 0.0,
            "max_recent_resident_faucet_to_sink": 0.0,
            "min_recent_resident_faucet_to_sink": float("inf"),
            "max_all_faucet_to_sink": 0.0,
            "max_player_faucet_to_sink": 0.0,
            "max_resident_gini": 0.0,
            "min_craft_rate": 1.0,
            "min_buy_rate": 1.0,
            "max_store": 0,
            "min_store": policy.supply_cap,
            "min_active_sink_share": 1.0,
            "total_overflow": 0,
            "runaway_flags": [],
        }

    # Any conservation or cap violation raises eco.LedgerError immediately
    # inside simulate_option_b / verify_conservation, so reaching the gates
    # dict below guarantees conservation held on every snapshot.
    conservation_pass = True
    affordability_exact = True

    for scenario in scenarios:
        players, residents = eco.SCENARIOS[scenario]
        for seed in seeds:
            cfg = eco.Config(days=max_days, players=players, residents=residents, seed=seed)
            report = simulate_option_b(cfg, policy, horizons=horizons)
            runs.append({"scenario": scenario, "seed": seed, "report": report})
            for row in report["horizons"]:
                h = row["day"]
                if h not in worst_by_horizon:
                    continue
                bucket = worst_by_horizon[h]
                res = row["economy"]["residents"]
                pl = row["economy"]["players"]
                tot = row["economy"]["all"]
                aff = row["affordability"]

                r_fs = res["faucet_to_sink"] if res["faucet_to_sink"] is not None else float("inf")
                rec_fs = res["recent_faucet_to_sink"] if res["recent_faucet_to_sink"] is not None else float("inf")
                all_fs = tot["faucet_to_sink"] if tot["faucet_to_sink"] is not None else float("inf")
                pl_fs = pl["faucet_to_sink"] if pl["faucet_to_sink"] is not None else float("inf")

                bucket["max_resident_faucet_to_sink"] = max(bucket["max_resident_faucet_to_sink"], r_fs)
                bucket["max_recent_resident_faucet_to_sink"] = max(bucket["max_recent_resident_faucet_to_sink"], rec_fs)
                bucket["min_recent_resident_faucet_to_sink"] = min(bucket["min_recent_resident_faucet_to_sink"], rec_fs)
                bucket["max_all_faucet_to_sink"] = max(bucket["max_all_faucet_to_sink"], all_fs)
                bucket["max_player_faucet_to_sink"] = max(bucket["max_player_faucet_to_sink"], pl_fs)
                bucket["max_resident_gini"] = max(bucket["max_resident_gini"], res["gini"])
                bucket["min_craft_rate"] = min(bucket["min_craft_rate"], aff["craft_rate"])
                bucket["min_buy_rate"] = min(bucket["min_buy_rate"], aff["buy_rate"])
                bucket["max_store"] = max(bucket["max_store"], row["largest_store"])
                bucket["min_store"] = min(bucket["min_store"], row["smallest_store"])
                bucket["min_active_sink_share"] = min(bucket["min_active_sink_share"], row["active_sink_share"])
                bucket["total_overflow"] += row["destroyed_raw"]["store_overflow"]

                if aff["craft_successes"] != aff["craft_attempts"] or aff["buy_successes"] != aff["buy_attempts"]:
                    affordability_exact = False
                for flag in row["flags"]:
                    if flag.startswith("RUNAWAY_"):
                        bucket["runaway_flags"].append(f"{scenario}:s{seed}:d{h}:{flag}")

    inflation_pass = all(
        b["max_resident_faucet_to_sink"] <= MAX_FAUCET_TO_SINK
        and b["max_all_faucet_to_sink"] <= MAX_FAUCET_TO_SINK
        and b["max_player_faucet_to_sink"] <= MAX_FAUCET_TO_SINK
        and not b["runaway_flags"]
        for b in worst_by_horizon.values()
    )
    gini_pass = all(b["max_resident_gini"] <= MAX_RESIDENT_GINI for b in worst_by_horizon.values())
    affordability_pass = affordability_exact and all(
        b["min_craft_rate"] >= MIN_AFFORDABILITY and b["min_buy_rate"] >= MIN_AFFORDABILITY
        for b in worst_by_horizon.values()
    )

    gates = {
        "conservation_pass": conservation_pass,
        "inflation_pass": inflation_pass,
        "gini_pass": gini_pass,
        "affordability_pass": affordability_pass,
        "all_gates_pass": conservation_pass and inflation_pass and gini_pass and affordability_pass,
    }
    return {
        "policy": asdict(policy) | {"seller_net_raw": policy.seller_net_raw, "exact_shift": policy.exact_shift},
        "horizons": {str(h): worst_by_horizon[h] for h in horizons},
        "gates": gates,
        "runs": runs,
    }


def select_winner(evaluations: list[dict]) -> dict | None:
    """Choose the best Option B candidate among those passing every gate."""
    passing = [ev for ev in evaluations if ev["gates"]["all_gates_pass"]]
    if not passing:
        return None

    def rank_key(ev):
        horizon_keys = sorted(ev["horizons"], key=int)
        first_h = ev["horizons"][horizon_keys[0]]
        last_h = ev["horizons"][horizon_keys[-1]]
        min_active = min(ev["horizons"][k]["min_active_sink_share"] for k in horizon_keys)
        zero_overflow = 0 if all(ev["horizons"][k]["total_overflow"] == 0 for k in horizon_keys) else 1
        exact_shift_rank = 0 if ev["policy"]["exact_shift"] is not None else 1
        return (
            zero_overflow,
            round(-min_active, 6),
            first_h["max_resident_faucet_to_sink"],
            last_h["max_resident_faucet_to_sink"],
            exact_shift_rank,
            first_h["max_resident_gini"],
            ev["policy"]["supply_cap"],
            ev["policy"]["name"],
        )

    return min(passing, key=rank_key)


def evaluate_all(
    policies: tuple[OptionBPolicy, ...] = CANDIDATES,
    *,
    scenarios: tuple[str, ...] = DEFAULT_SCENARIOS,
    seeds: tuple[int, ...] = DEFAULT_SEEDS,
    horizons: tuple[int, ...] = DEFAULT_HORIZONS,
):
    """Evaluate all Option B policies and pick the deterministic winner."""
    evaluations = [
        evaluate_policy(policy, scenarios=scenarios, seeds=seeds, horizons=horizons)
        for policy in policies
    ]
    winner = select_winner(evaluations)
    return {
        "scenarios": list(scenarios),
        "seeds": list(seeds),
        "horizons": list(horizons),
        "gates": {
            "max_faucet_to_sink": MAX_FAUCET_TO_SINK,
            "max_resident_gini": MAX_RESIDENT_GINI,
            "min_affordability": MIN_AFFORDABILITY,
        },
        "winner": winner["policy"]["name"] if winner else None,
        "candidates": evaluations,
    }


CSV_COLUMNS = (
    "candidate", "supply_cap", "spoilage_bps", "upkeep_raw", "stall_tax_raw",
    "scenario", "seed", "day", "residents_faucet_raw", "residents_sink_raw",
    "residents_net_raw", "residents_faucet_to_sink", "residents_recent_faucet_to_sink",
    "residents_gini", "all_faucet_to_sink", "players_faucet_to_sink",
    "craft_rate", "buy_rate", "smallest_store", "mean_store", "largest_store",
    "active_sink_share", "store_overflow", "daily_spoilage", "daily_upkeep", "stall_tax",
    "stall_state", "flags",
)


def csv_rows(summary: dict):
    for cand in summary["candidates"]:
        pol = cand["policy"]
        for run in cand["runs"]:
            for row in run["report"]["horizons"]:
                res = row["economy"]["residents"]
                pl = row["economy"]["players"]
                tot = row["economy"]["all"]
                aff = row["affordability"]
                d = row["destroyed_raw"]
                yield {
                    "candidate": pol["name"],
                    "supply_cap": pol["supply_cap"],
                    "spoilage_bps": pol["spoilage_bps"],
                    "upkeep_raw": pol["upkeep_raw"],
                    "stall_tax_raw": pol["stall_tax_raw"],
                    "scenario": run["scenario"],
                    "seed": run["seed"],
                    "day": row["day"],
                    "residents_faucet_raw": res["faucet_raw"],
                    "residents_sink_raw": res["sink_raw"],
                    "residents_net_raw": res["net_raw"],
                    "residents_faucet_to_sink": res["faucet_to_sink"],
                    "residents_recent_faucet_to_sink": res["recent_faucet_to_sink"],
                    "residents_gini": res["gini"],
                    "all_faucet_to_sink": tot["faucet_to_sink"],
                    "players_faucet_to_sink": pl["faucet_to_sink"],
                    "craft_rate": aff["craft_rate"],
                    "buy_rate": aff["buy_rate"],
                    "smallest_store": row["smallest_store"],
                    "mean_store": row["mean_store"],
                    "largest_store": row["largest_store"],
                    "active_sink_share": row["active_sink_share"],
                    "store_overflow": d["store_overflow"],
                    "daily_spoilage": d["daily_spoilage"],
                    "daily_upkeep": d["daily_upkeep"],
                    "stall_tax": d["stall_tax"],
                    "stall_state": row["stall"]["state"],
                    "flags": " ".join(row["flags"]),
                }


def to_json(summary: dict) -> str:
    return json.dumps(summary, indent=2) + "\n"


def to_csv(summary: dict) -> str:
    out = io.StringIO()
    writer = csv.DictWriter(out, CSV_COLUMNS, lineterminator="\n")
    writer.writeheader()
    writer.writerows(csv_rows(summary))
    return out.getvalue()


def to_markdown(summary: dict) -> str:
    horizons = summary["horizons"]
    parts = [
        f"# Option B Economy Sweep ({', '.join(summary['scenarios'])}; "
        f"seeds {', '.join(map(str, summary['seeds']))}; "
        f"horizons {', '.join(map(str, horizons))} days)",
        f"Winner: `{summary['winner'] or 'none'}`",
    ]
    head = [
        "Candidate", "Cap", "Spoil bps", "Upkeep", "Tax",
        *[f"Max res F/S d{h}" for h in horizons],
        *[f"Max rec F/S d{h}" for h in horizons],
        *[f"Max Gini d{h}" for h in horizons],
        "Min craft/buy", "Min active share", "Max store", "Gates",
    ]
    rows = []
    for cand in summary["candidates"]:
        p = cand["policy"]
        hs = [cand["horizons"][str(h)] for h in horizons]
        min_craft = min(b["min_craft_rate"] for b in hs)
        min_buy = min(b["min_buy_rate"] for b in hs)
        min_active = min(b["min_active_sink_share"] for b in hs)
        max_store = max(b["max_store"] for b in hs)
        g = cand["gates"]
        verdict = "PASS" if g["all_gates_pass"] else "FAIL(" + ",".join(
            label for key, label in (
                ("conservation_pass", "cons"),
                ("inflation_pass", "infl"),
                ("gini_pass", "gini"),
                ("affordability_pass", "afford"),
            ) if not g[key]
        ) + ")"
        rows.append([
            p["name"], p["supply_cap"], p["spoilage_bps"], p["upkeep_raw"], p["stall_tax_raw"],
            *[f"{b['max_resident_faucet_to_sink']:.4f}" for b in hs],
            *[f"{b['max_recent_resident_faucet_to_sink']:.4f}" for b in hs],
            *[f"{b['max_resident_gini']:.4f}" for b in hs],
            f"{min_craft * 100:.0f}%/{min_buy * 100:.0f}%",
            f"{min_active:.3f}",
            max_store,
            verdict,
        ])
    parts.append(eco.markdown_table(head, rows))
    return "\n\n".join(parts) + "\n"


EXPORTS = {"json": to_json, "csv": to_csv, "markdown": to_markdown}


def _parse_int_list(text: str, name: str) -> tuple[int, ...]:
    parts = [part.strip() for part in text.split(",") if part.strip()]
    if not parts:
        raise ValueError(f"{name} must list at least one integer")
    try:
        return tuple(int(part) for part in parts)
    except ValueError as err:
        raise ValueError(f"{name} must contain whole numbers: {text!r}") from err


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__,
        allow_abbrev=False,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument(
        "--horizons",
        default=",".join(map(str, DEFAULT_HORIZONS)),
        help="comma-separated world-day horizons (default: 365,1000)",
    )
    parser.add_argument(
        "--scenarios",
        default=",".join(DEFAULT_SCENARIOS),
        help="comma-separated scenarios from solo,seats16,crowd64",
    )
    parser.add_argument(
        "--seeds",
        default=",".join(map(str, DEFAULT_SEEDS)),
        help="comma-separated integer seeds (default: 7,42,99)",
    )
    parser.add_argument(
        "--candidate",
        choices=[*CANDIDATES_BY_NAME, "all"],
        default="all",
        help="evaluate one named candidate or all Option B candidates",
    )
    parser.add_argument("--summary", action="store_true", help="print the Markdown summary table")
    for name in EXPORTS:
        parser.add_argument(f"--{name}", type=Path, metavar="FILE", help="new file, never overwritten")
    parser.add_argument(
        "--fail-on-no-winner",
        action="store_true",
        help="exit 1 if no evaluated candidate passes every gate",
    )
    args = parser.parse_args(argv)
    chosen = {name: path for name in EXPORTS if (path := getattr(args, name))}
    try:
        horizons = _parse_int_list(args.horizons, "horizons")
        for h in horizons:
            if not 1 <= h <= eco.MAX_DAYS:
                raise ValueError(f"horizon must be from 1 to {eco.MAX_DAYS}")
        seeds = _parse_int_list(args.seeds, "seeds")
        for s in seeds:
            if not 0 <= s <= eco.MASK:
                raise ValueError("seed must fit in u64")
        scenarios = tuple(part.strip() for part in args.scenarios.split(",") if part.strip())
        if not scenarios or any(sc not in eco.SCENARIOS for sc in scenarios):
            raise ValueError(f"scenarios must come from {', '.join(eco.SCENARIOS)}")
        policies = CANDIDATES if args.candidate == "all" else (CANDIDATES_BY_NAME[args.candidate],)
        summary = evaluate_all(policies, scenarios=scenarios, seeds=seeds, horizons=horizons)
        texts = {name: EXPORTS[name](summary) for name in chosen}
        for name, path in chosen.items():
            with path.open("x", encoding="utf-8", newline="\n") as output:
                output.write(texts[name])
    except (OSError, ValueError, eco.LedgerError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    if args.summary or not chosen:
        sys.stdout.write(to_markdown(summary))
    return int(args.fail_on_no_winner and summary["winner"] is None)


if __name__ == "__main__":
    sys.exit(main())
