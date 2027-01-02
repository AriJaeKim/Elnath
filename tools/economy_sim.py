#!/usr/bin/env python3
"""Forecast Elnath's item faucets and sinks over 30, 90 and 365 world days.

Elnath has no coin. Raw materials are what players barter and pay with, so all
values here are raw-material units (raw): one Reed, Clay, Ore or resident supply
is worth 1 raw, and a crafted piece is worth the 2 raw a player spends on it.

This is a balance forecast, not a replay. Rules and numbers come from the crate
sources named below, and test_economy_sim.py fails if they drift. Player habits
and village layout are assumptions, grouped under "Assumptions".
"""
import argparse
from bisect import bisect_right
from collections import Counter, deque
import csv
from dataclasses import asdict, dataclass
import importlib.util
import io
import json
import os
from pathlib import Path
import random
import stat
import sys
import tempfile

# crates/elnath_core/src/lib.rs
TICKS_PER_SECOND = 60
# crates/elnath_core/src/craft.rs
INVENTORY_SLOTS = 16
MAX_SKILL_LEVEL = 5
LEVEL_XP = (2, 5, 9, 14, 20)
ATHLETICS_MM_PER_XP = 25_000
BASE_QUALITY = 30
QUALITY_PER_LEVEL = 14
MAX_STREAK = 5
RECIPE_INPUTS = 2  # every recipe takes two raw materials
# crates/elnath_core/src/content.rs
CRAFT_TICKS = 120
ACTIVITY_SECONDS = 5
# crates/elnath_sim/src/clock.rs
DAY_SECONDS = 240
WEATHER_PERIOD_SECONDS = 30
# crates/elnath_sim/src/craft.rs
GATHER_TICKS = 60
GATHER_TICKS_PER_ATHLETICS_LEVEL = 6
BARTER_TICKS = 60
BARTER_COST = 2
BUY_COST = 3
DOSE = 3  # halved tasks per tonic or ration
# crates/elnath_sim/src/market.rs
SLOTS_PER_KIND = 8
SHELF_LIFE_DAYS = 14
RESERVED_SLOTS = SLOTS_PER_KIND // 2
# crates/elnath_sim/src/routine.rs and social.rs
NEED_CAP = 12
QUALITY_PER_TRUST = 25
SHORTAGE_GIFT_TRUST = 2
SHORTAGE_GATHER_SCORE = 24
GATHERING_SOCIAL_SCORE = 10
COMMISSION_TRUST = 2
MAX_TRUST = 100
MAX_RESIDENT_SUPPLIES = 64
DAILY_SPOILAGE_BPS = 1_250
STALL_TAX_RAW = 1  # the buyer still pays BUY_COST
MAX_SUPPLIES = 65_535  # u16, the only limit under the rules before the sinks (sinks=False)
# crates/elnath_sim/src/events.rs
SHORTAGE_PER_RESIDENT = 2
SHORTAGE_GIFT_RELIEF = 2
MAX_SHORTAGE = 1_000

# Assumptions. None of these exist in the game.
VILLAGE_RESIDENTS = 16  # residents per settlement, the largest generated village
FORGE_SHARE = 0.25  # share of lots that are forges, at least one per village
COMMUTE_SECONDS = (3, 8)  # walk between two workplaces, 7 to 18 m at 2.25 m/s
FRIENDS_AFTER_DAYS = 3  # by then residents have three friends for the evening bonus
PLAYER_TRAVEL_MM_PER_DAY = 100_000
BREW_EVERY_DAYS = 7  # one tonic and one ration, as in economy_stress.rs
PACK_TRIM_ABOVE = 10  # give crafted pieces away above this many
PACK_KEEP = 2
DEFAULT_PLAY_SECONDS = 120  # half of each 240-second day spent on timed actions
DEFAULT_BUY_CHANCE = 0.5  # chance per player-day of buying the newest stall piece

# Alarm levels chosen for this tool. They are not balance targets.
RUNAWAY_RATIO = 1.15  # same 15% surplus as economy_audit.py
UPPER_TIER_ALARM = 0.5  # share of pieces that are Masterwork or Legendary
GINI_ALARM = 0.6
WINDOW_DAYS = 30

RAW_VALUE = 1
CRAFTED_VALUE = RECIPE_INPUTS * RAW_VALUE
HORIZONS = (30, 90, 365)
SCENARIOS = {"solo": (1, 16), "seats16": (16, 16), "crowd64": (16, 64)}
MAX_DAYS = 3_650
MAX_PLAYERS = 256
MAX_RESIDENTS = 256

PERIODS = DAY_SECONDS // WEATHER_PERIOD_SECONDS
SHELF_LIFE_PERIODS = SHELF_LIFE_DAYS * PERIODS
SHORTAGE_PERIODS = PERIODS  # SHORTAGE_SECONDS is one day
CLEAR, BREEZE, RAIN, STORM = range(4)
WORK, GATHER, SOCIALIZE, EXPLORE, REST = range(5)  # Goal order. Later goals win ties.
OUTDOORS = (False, True, True, True, False)
# Phase starts from crates/elnath_sim/src/clock.rs. Morning and midday score the same.
MORNING_SECOND, DUSK_SECOND, NIGHT_SECOND = 60, 150, 190
STANDARD, MASTERWORK, LEGENDARY = range(3)
# More work sessions than fit in one period, so such a store cannot run out in it.
AMPLE = WEATHER_PERIOD_SECONDS // ACTIVITY_SECONDS + 1
MASK = (1 << 64) - 1


class LedgerError(RuntimeError):
    """Flows and holdings disagree. The simulator itself is wrong."""


@dataclass(frozen=True)
class Config:
    days: int = 365
    players: int = 16
    residents: int = 16
    seed: int = 42
    play_seconds: int = DEFAULT_PLAY_SECONDS
    buy_chance: float = DEFAULT_BUY_CHANCE
    sinks: bool = True  # False forecasts the rules before the store cap, spoilage and tax

    def __post_init__(self):
        for name, low, high in (("days", 1, MAX_DAYS), ("players", 0, MAX_PLAYERS),
                                ("residents", 1, MAX_RESIDENTS), ("seed", 0, MASK),
                                ("play_seconds", 0, DAY_SECONDS)):
            value = getattr(self, name)
            if type(value) is not int or not low <= value <= high:
                raise ValueError(f"{name} must be a whole number from {low} to {high}")
        if type(self.buy_chance) not in (int, float) or not 0 <= self.buy_chance <= 1:
            raise ValueError("buy_chance must be from 0 to 1")
        if type(self.sinks) is not bool:
            raise ValueError("sinks must be true or false")


def weather_roll(seed, day, period):
    z = seed ^ (day * 0x9E3779B97F4A7C15 & MASK) ^ ((period + 1) * 0xD1B54A32D192ED03 & MASK)
    z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9 & MASK
    z = (z ^ (z >> 27)) * 0x94D049BB133111EB & MASK
    return z ^ (z >> 31)


def day_weather(seed, day):
    """Severity in each 30-second period. Matches WorldClock::at_second."""
    first = weather_roll(seed, day, 0) % 16
    severity = CLEAR if first < 8 else BREEZE if first < 13 else RAIN if first < 15 else STORM
    result = [severity]
    for period in range(1, PERIODS):
        drift = weather_roll(seed, day, period) % 8
        severity = max(severity - 1, CLEAR) if drift < 3 else severity if drift < 6 else min(severity + 1, STORM)
        result.append(severity)
    return result


def level(xp):
    return bisect_right(LEVEL_XP, xp)


def quality(skill_level):
    return BASE_QUALITY + QUALITY_PER_LEVEL * skill_level


def tier(skill_level, streak):
    if skill_level == MAX_SKILL_LEVEL and streak >= MAX_STREAK:
        return LEGENDARY
    return MASTERWORK if skill_level >= 3 and streak >= 3 else STANDARD


def daily_order(role, day, shortage):
    """The piece a resident asks for and its lowest accepted quality."""
    if role == "smith":
        return "Blade", quality(1)
    if role == "potter":
        return "Pot", quality(2)
    return ("HerbalTonic" if shortage or day % 2 else "WayfarerRation"), quality(0)


def gini(values):
    """0 when everyone holds the same, near 1 when one holder has it all."""
    ordered = sorted(values)
    total = sum(ordered)
    if not total:
        return 0.0
    n = len(ordered)
    return sum((2 * i - n + 1) * v for i, v in enumerate(ordered)) / (n * total)


class Resident:
    """One villager. `run` follows Routine::decide_amid a session at a time."""

    def __init__(self, role, rng):
        self.role = role
        # Cottage potters work at a forge, and growers keep a cottage bench.
        self.ware = "Pot" if role == "farmer" else "Blade"
        primary = rng.randrange(4)
        secondary = (primary + 1 + rng.randrange(3)) % 4
        self.commute = rng.randint(*COMMUTE_SECONDS)
        likes = (WORK, EXPLORE, REST, SOCIALIZE)
        base = [0] * 5
        base[likes[primary]] += 9
        base[likes[secondary]] += 4
        base[{"smith": EXPLORE, "potter": GATHER, "farmer": WORK}[role]] += 6
        base[GATHER if role == "farmer" else SOCIALIZE] += 8  # motivation
        base[SOCIALIZE] += 3  # every resident remembers settling here
        self.base = base
        self.supplies = self.made = self.xp = 0
        self.filled_day = -1
        self.ids = {}
        self.states = []
        self.memo = {}
        self.state = self.intern(((0,) * 5, REST, 0, 0))

    def intern(self, state):
        known = self.ids.get(state)
        if known is None:
            known = self.ids[state] = len(self.states)
            self.states.append(state)
        return known

    def choose(self, needs, second, weather, shortage, gathering, friends, supplies):
        scores = [need + bonus for need, bonus in zip(needs, self.base)]
        scores[WORK if supplies else GATHER] += 8
        if second < MORNING_SECOND:
            scores[GATHER] += 8
        elif second < DUSK_SECOND:
            scores[WORK] += 14
        elif second < NIGHT_SECOND:
            scores[SOCIALIZE] += 12 + 2 * friends + (GATHERING_SOCIAL_SCORE if gathering else 0)
        else:
            scores[REST] += 24
        if weather == BREEZE:
            scores[EXPLORE] += 3
        elif weather == RAIN:
            scores[GATHER] -= 6
            scores[EXPLORE] -= 6
            scores[SOCIALIZE] -= 4
            scores[WORK] += 4
            scores[REST] += 4
        elif weather == STORM:
            scores[REST] += 12
            return REST if scores[REST] >= scores[WORK] else WORK
        if shortage:
            scores[GATHER] += SHORTAGE_GATHER_SCORE
        best = max(scores)
        return 4 - scores[::-1].index(best)

    def walk(self, start, goal):
        if start == goal:
            return 0
        return 1 if {start, goal} == {REST, GATHER} else self.commute

    def run(self, state, period, weather, shortage, gathering, friends, supplies, room):
        """Next state, gathering sessions and work sessions that had material."""
        needs, goal, active, walk = state
        needs = list(needs)
        second = period * WEATHER_PERIOD_SECONDS
        end = second + WEATHER_PERIOD_SECONDS
        gathers = works = 0
        env = weather, shortage, gathering, friends
        if weather == STORM and OUTDOORS[goal]:
            active = 0
        if not active and not (weather == STORM and not OUTDOORS[goal]):
            chosen = self.choose(needs, second, *env, supplies)
            if chosen != goal:
                goal, walk = chosen, self.walk(goal, chosen)
        while second < end:
            step = min(walk or ACTIVITY_SECONDS - active, end - second)
            second += step
            needs = [min(need + step, NEED_CAP) for need in needs]
            if walk:
                walk -= step
                continue
            active += step
            if active < ACTIVITY_SECONDS:
                break
            active = 0
            needs[goal] = 0
            if goal == GATHER:
                gathers += 1
                supplies += 1
            elif goal == WORK and supplies:
                works += 1
                supplies -= room
            if weather == STORM or second == end:
                continue  # shelter until the storm ends, or decide in the next period
            chosen = self.choose(needs, second, *env, supplies)
            if chosen != goal:
                goal, walk = chosen, self.walk(goal, chosen)
        return self.intern((tuple(needs), goal, active, walk)), gathers, works


class Village:
    def __init__(self, count, rng, sinks=True):
        self.sinks = sinks
        roles = ["smith" if i == 0 or rng.random() < FORGE_SHARE else rng.choice(("potter", "farmer"))
                 for i in range(count)]
        self.residents = [Resident(role, rng) for role in roles]
        self.peers = {ware: [r for r in self.residents if r.ware == ware] for ware in ("Blade", "Pot")}
        # Each shelf is oldest first: (period made, maker, quality).
        self.stall = {"Blade": deque(), "Pot": deque()}
        self.extra = rng.choice(("Clay", "Ore", None))  # local material besides Reed
        self.shortage = self.shortage_until = 0
        self.stormy = False

    def advance_events(self, weather, now):
        if weather == STORM:
            self.stormy = True
        elif self.stormy:
            self.stormy = False
            wanted = min(len(self.residents) * SHORTAGE_PER_RESIDENT, MAX_SHORTAGE)
            self.shortage = max(self.shortage, wanted)
            self.shortage_until = now + SHORTAGE_PERIODS
        if now >= self.shortage_until:
            self.shortage = 0

    def has_turn(self, resident, now):
        """Market::has_turn: makers with fewer pieces hold up to four open slots."""
        shelf = self.stall[resident.ware]
        fresh = len(shelf)
        for made_at, _, _ in shelf:
            if now - made_at < SHELF_LIFE_PERIODS:
                break
            fresh -= 1
        open_slots = SLOTS_PER_KIND - fresh
        if open_slots <= 0:
            return False
        if open_slots > RESERVED_SLOTS:
            return True
        made = resident.made
        return open_slots > min(RESERVED_SLOTS, sum(r.made < made for r in self.peers[resident.ware]))

    def period(self, period, weather, now, friends, flows):
        self.advance_events(weather, now)
        shortage = self.shortage > 0
        gathering = bool(friends and period in (5, 6) and weather <= BREEZE and not shortage)
        env = ((((period << 2 | weather) << 1 | shortage) << 1 | gathering) << 1 | bool(friends)) << 4
        for resident in self.residents:
            supplies = resident.supplies
            stock = min(supplies, AMPLE)
            room = stock < AMPLE and self.has_turn(resident, now)
            key = resident.state << 12 | env | stock << 1 | room
            result = resident.memo.get(key)
            if result is None:
                result = resident.memo[key] = resident.run(
                    resident.states[resident.state], period, weather, shortage, gathering,
                    friends, stock, room)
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
                resident.xp += 1

    def store(self, resident, amount, flows):
        cap = MAX_RESIDENT_SUPPLIES if self.sinks else MAX_SUPPLIES
        kept = min(amount, cap - resident.supplies)
        resident.supplies += kept
        flows["supply_overflow"] += amount - kept

    def spoil(self, flows):
        """Midnight: each store loses 12.5%, rounded down, so under 8 raw loses nothing."""
        if self.sinks:
            for resident in self.residents:
                lost = resident.supplies * DAILY_SPOILAGE_BPS // 10_000
                resident.supplies -= lost
                flows["spoilage_lost"] += lost

    def stock(self, resident, now, flows):
        resident.supplies -= 1
        resident.made += 1
        shelf = self.stall[resident.ware]
        if len(shelf) == SLOTS_PER_KIND:
            shelf.popleft()
            flows["stall_discarded"] += 1
        skill = level(resident.xp)
        shelf.append((now, resident, quality(skill)))
        flows["resident_made"] += 1
        flows[f"resident_tier{tier(skill, min(resident.made, MAX_STREAK))}"] += 1


class Player:
    """A daily visitor: craft one piece, serve an order, sometimes buy."""

    def __init__(self, index, village, rng):
        self.village = village
        self.rng = rng
        self.trade = ("Pot", "Blade", "orders")[index % 3]
        self.raw = Counter()
        self.pieces = deque()  # (kind, quality, made by this player)
        self.xp = Counter()
        self.travel_mm = 0
        self.streak = 0
        self.last_kind = None
        self.gather_boost = self.craft_boost = 0
        self.trust = [0] * len(village.residents)
        self.next_gift = index

    def value(self):
        return sum(self.raw.values()) * RAW_VALUE + len(self.pieces) * CRAFTED_VALUE

    def carried(self):
        return sum(self.raw.values()) + len(self.pieces)

    def spend(self, ticks):
        if ticks > self.ticks:
            return False
        self.ticks -= ticks
        return True

    def gather(self, kind, flows):
        ticks = GATHER_TICKS - GATHER_TICKS_PER_ATHLETICS_LEVEL * level(self.travel_mm // ATHLETICS_MM_PER_XP)
        if self.gather_boost:
            ticks //= 2
        if self.carried() >= INVENTORY_SLOTS or not self.spend(ticks):
            return False
        self.gather_boost -= bool(self.gather_boost)
        self.raw[kind] += 1
        flows["player_gathered"] += 1
        return True

    def obtain(self, kind, count, flows):
        """Gather a local material, or barter two reeds for each foreign one."""
        while self.raw[kind] < count:
            if kind in ("Reed", self.village.extra):
                if not self.gather(kind, flows):
                    return False
                continue
            while self.raw["Reed"] < BARTER_COST:
                if not self.gather("Reed", flows):
                    return False
            if not self.spend(BARTER_TICKS):
                return False
            self.raw["Reed"] -= BARTER_COST
            self.raw[kind] += 1
            flows["barters"] += 1
        return True

    def craft(self, kind, flows):
        second = {"Pot": "Clay", "Blade": "Ore", "HerbalTonic": "Clay", "WayfarerRation": "Reed"}[kind]
        # The bartered material comes first because a barter spends reeds.
        ready = (self.obtain("Reed", 2, flows) if second == "Reed" else
                 self.obtain(second, 1, flows) and self.obtain("Reed", 1, flows))
        ticks = CRAFT_TICKS // 2 if self.craft_boost else CRAFT_TICKS
        if not ready or not self.spend(ticks):
            return False
        self.craft_boost -= bool(self.craft_boost)
        self.raw["Reed"] -= 1
        self.raw[second] -= 1
        skill = level(self.xp[kind])
        self.streak = min(self.streak + 1, MAX_STREAK) if self.last_kind == kind else 1
        self.last_kind = kind
        self.xp[kind] += 1  # each recipe has its own trade skill
        self.pieces.append((kind, quality(skill), True))
        flows["player_made"] += 1
        flows[f"player_tier{tier(skill, self.streak)}"] += 1
        return True

    def earn(self, slot, points, flows):
        kept = min(points, MAX_TRUST - self.trust[slot])
        self.trust[slot] += kept
        flows["trust_earned"] += kept
        flows["trust_wasted"] += points - kept

    def gift_trust(self, piece_quality):
        bonus = SHORTAGE_GIFT_TRUST if self.village.shortage else 0
        return 1 + piece_quality // QUALITY_PER_TRUST + bonus

    def fill_order(self, day, flows):
        for slot, resident in enumerate(self.village.residents):
            if resident.filled_day == day:
                continue
            kind, minimum = daily_order(resident.role, day, self.village.shortage > 0)
            for piece in reversed(self.pieces):
                if piece[0] == kind and piece[1] >= minimum and piece[2]:
                    self.pieces.remove(piece)
                    resident.filled_day = day
                    self.earn(slot, self.gift_trust(piece[1]) + COMMISSION_TRUST, flows)
                    self.xp[kind] += 1  # the maker bonus
                    flows["commissions"] += 1
                    self.relieve()
                    return

    def relieve(self):
        self.village.shortage = max(0, self.village.shortage - SHORTAGE_GIFT_RELIEF)

    def buy(self, flows):
        """Pay three raw for the newest piece. The seller stores what the stall tax leaves."""
        shelf = max(self.village.stall.values(), key=lambda s: s[-1][0] if s else -1)
        if not shelf or self.carried() + BUY_COST > INVENTORY_SLOTS:
            return
        while sum(self.raw.values()) < BUY_COST:
            if not self.gather("Reed", flows):
                return
        _, seller, piece_quality = shelf.pop()
        for _ in range(BUY_COST):
            self.raw[max(sorted(self.raw), key=self.raw.__getitem__)] -= 1
        tax = STALL_TAX_RAW if self.village.sinks else 0
        self.village.store(seller, BUY_COST - tax, flows)
        flows["market_tax_burned"] += tax
        self.pieces.append((seller.ware, piece_quality, False))
        flows["purchases"] += 1

    def give_away(self, flows):
        """Trim the pack by gifting the oldest pieces to each neighbour in turn."""
        if len(self.pieces) <= PACK_TRIM_ABOVE:
            return
        while len(self.pieces) > PACK_KEEP:
            slot = self.next_gift % len(self.trust)
            self.next_gift += 1
            self.earn(slot, self.gift_trust(self.pieces.popleft()[1]), flows)
            flows["crafted_gifts"] += 1
            self.relieve()

    def visit(self, day, play_seconds, buy_chance, flows):
        self.ticks = play_seconds * TICKS_PER_SECOND
        wants_to_buy = self.rng.random() < buy_chance  # drawn daily to keep streams aligned
        if not play_seconds:
            return
        self.travel_mm += PLAYER_TRAVEL_MM_PER_DAY
        residents = self.village.residents
        self.village.store(residents[(day + self.next_gift) % len(residents)], 1, flows)
        flows["help"] += 1
        if self.village.shortage and self.gather("Reed", flows):
            self.raw["Reed"] -= 1
            self.village.store(residents[day % len(residents)], 1, flows)
            self.earn(day % len(residents), 1 + SHORTAGE_GIFT_TRUST, flows)
            flows["relief_gifts"] += 1
            self.relieve()
        if day % BREW_EVERY_DAYS == BREW_EVERY_DAYS - 1:
            for kind, boost in (("HerbalTonic", "gather_boost"), ("WayfarerRation", "craft_boost")):
                if not getattr(self, boost) and self.craft(kind, flows):
                    self.pieces.pop()
                    setattr(self, boost, DOSE)
                    flows["doses"] += 1
        kind = self.trade
        if kind == "orders":
            kind = daily_order("farmer", day, self.village.shortage > 0)[0]
        self.craft(kind, flows)
        self.fill_order(day, flows)
        if wants_to_buy:
            self.buy(flows)
        self.give_away(flows)


def ledger(flows):
    """Value created and destroyed in raw units, per side of the stall counter."""
    f = flows
    tax = f["market_tax_burned"] * RAW_VALUE
    sale = f["purchases"] * BUY_COST - tax  # what reaches the seller
    piece = f["purchases"] * CRAFTED_VALUE
    destroyed = {
        "barter_fee": f["barters"] * (BARTER_COST - 1) * RAW_VALUE,
        "boost_doses": f["doses"] * CRAFTED_VALUE,
        "commissions": f["commissions"] * CRAFTED_VALUE,
        "crafted_gifts": f["crafted_gifts"] * CRAFTED_VALUE,
        "stall_discards": f["stall_discarded"] * CRAFTED_VALUE,
        "store_overflow": f["supply_overflow"] * RAW_VALUE,
        "store_spoilage": f["spoilage_lost"] * RAW_VALUE,
        "market_tax": tax,
    }
    created = {
        "player_gathering": f["player_gathered"] * RAW_VALUE,
        "resident_gathering": f["resident_gathered"] * RAW_VALUE,
        "resident_labour": f["resident_made"] * (CRAFTED_VALUE - RAW_VALUE),
        "player_help": f["help"] * RAW_VALUE,
    }
    residents_out = destroyed["stall_discards"] + destroyed["store_overflow"] + destroyed["store_spoilage"]
    relief = f["relief_gifts"] * RAW_VALUE
    sides = {
        "players": (created["player_gathering"] + piece,
                    sum(destroyed.values()) - residents_out + sale + relief),
        "residents": (sum(created.values()) - created["player_gathering"] + sale + relief,
                      residents_out + piece),
        "all": (sum(created.values()), sum(destroyed.values())),
    }
    return created, destroyed, sides


def ratio(faucet, sink):
    return round(faucet / sink, 4) if sink else None


def share(part, whole):
    return round(part / whole, 4) if whole else 0.0


def upper_tiers(flows, maker):
    counts = [flows[f"{maker}_tier{grade}"] for grade in (STANDARD, MASTERWORK, LEGENDARY)]
    return {"standard": counts[0], "masterwork": counts[1], "legendary": counts[2],
            "upper_share": share(counts[1] + counts[2], sum(counts))}


def shelf_state(made, sold, discarded, fill):
    if not made and not sold:
        return "idle"
    if fill < 1:
        return "sold out"
    return "glut" if discarded > sold else "balanced"


def snapshot(day, config, flows, earlier, fills, villages, players):
    created, destroyed, sides = ledger(flows)
    held_players = [p.value() for p in players]
    residents = [r for village in villages for r in village.residents]
    listed = Counter(maker for v in villages for shelf in v.stall.values() for _, maker, _ in shelf)
    held_residents = [r.supplies * RAW_VALUE + listed[r] * CRAFTED_VALUE for r in residents]
    holdings = {"players": held_players, "residents": held_residents,
                "all": held_players + held_residents}
    window = Counter({key: flows[key] - earlier[key] for key in flows})
    recent = ledger(window)[2]
    window_days = min(day, WINDOW_DAYS)

    economy = {}
    for name, (faucet, sink) in sides.items():
        held = sum(holdings[name])
        if faucet - sink != held:
            raise LedgerError(f"day {day}: {name} should hold {faucet - sink} raw and hold {held}")
        into, out = recent[name]
        economy[name] = {
            "faucet_raw": faucet, "sink_raw": sink, "net_raw": faucet - sink,
            "faucet_to_sink": ratio(faucet, sink),
            "recent_net_raw_per_day": round((into - out) / window_days, 2),
            "recent_faucet_to_sink": ratio(into, out),
            "gini": round(gini(holdings[name]), 4),
        }
    made, sold, discarded = (window[key] for key in ("resident_made", "purchases", "stall_discarded"))
    fill = sum(fills) / len(fills)
    spread = max((max(r.made for r in peers) - min(r.made for r in peers)
                  for v in villages for peers in v.peers.values() if peers), default=0)
    stall = {"recent_mean_fill": round(fill, 2), "slots": 2 * SLOTS_PER_KIND,
             "recent_made_per_day": round(made / window_days, 2),
             "recent_sold_per_day": round(sold / window_days, 2),
             "recent_discarded_per_day": round(discarded / window_days, 2),
             "practice_share": share(flows["resident_practice"],
                                     flows["resident_practice"] + flows["resident_made"]),
             "largest_maker_gap": spread, "state": shelf_state(made, sold, discarded, fill)}
    tiers = {maker: upper_tiers(flows, maker) | {
        "recent_upper_share": upper_tiers(window, maker)["upper_share"]} for maker in ("player", "resident")}
    row = {"day": day, "economy": economy, "tiers": tiers, "stall": stall,
           "largest_store": max(r.supplies for r in residents),
           "created_raw": created, "destroyed_raw": destroyed,
           "flows": {key: flows[key] for key in sorted(flows)}}
    row["flags"] = find_flags(
        row,
        config,
        supply_cap=MAX_RESIDENT_SUPPLIES if config.sinks else MAX_SUPPLIES,
    )
    return row


def find_flags(row, config, *, supply_cap=MAX_SUPPLIES):
    """Alarms over the last 30 days, so an opening stock-up fades from view."""
    if type(supply_cap) is not int or not 1 <= supply_cap <= MAX_SUPPLIES:
        raise ValueError(f"supply_cap must be a whole number from 1 to {MAX_SUPPLIES}")
    flags = []
    for name in ("players", "residents"):
        if name == "players" and not config.players:
            continue
        side = row["economy"][name]
        net, rate = side["recent_net_raw_per_day"], side["recent_faucet_to_sink"]
        if net > 0 and (rate is None or rate > RUNAWAY_RATIO):
            flags.append(f"RUNAWAY_INFLATION:{name}")
        if net < 0 and rate is not None and rate < 1 / RUNAWAY_RATIO:
            flags.append(f"RUNAWAY_DEFLATION:{name}")
        if side["gini"] > GINI_ALARM:
            flags.append(f"WEALTH_CONCENTRATION:{name}")
    for maker, tiers in row["tiers"].items():
        if tiers["recent_upper_share"] > UPPER_TIER_ALARM:
            flags.append(f"TIER_INFLATION:{maker}")
    if row["stall"]["state"] in ("glut", "sold out"):
        flags.append("STALL_" + row["stall"]["state"].upper().replace(" ", "_"))
    if row["largest_store"] >= supply_cap:
        flags.append("SUPPLY_CAP_REACHED")
    return flags


def report_days(days):
    return sorted({h for h in HORIZONS if h < days} | {days})


def simulate(config):
    rng = random.Random(config.seed)
    sizes = [min(VILLAGE_RESIDENTS, config.residents - at)
             for at in range(0, config.residents, VILLAGE_RESIDENTS)]
    villages = [Village(size, random.Random(rng.getrandbits(64)), config.sinks) for size in sizes]
    players = [Player(i, villages[i % len(villages)], random.Random(rng.getrandbits(64)))
               for i in range(config.players)]
    flows = Counter()
    for key in ("player_gathered", "player_made", "barters", "doses", "commissions", "crafted_gifts",
                "relief_gifts", "help", "purchases", "trust_earned", "trust_wasted", "resident_gathered",
                "resident_made", "resident_practice", "stall_discarded", "supply_overflow",
                "spoilage_lost", "market_tax_burned",
                *(f"{maker}_tier{grade}" for maker in ("player", "resident") for grade in range(3))):
        flows[key] = 0
    wanted = report_days(config.days)
    starts = {max(0, day - WINDOW_DAYS) for day in wanted}
    earlier = {}
    fills = deque(maxlen=WINDOW_DAYS)
    rows = []
    for day in range(config.days):
        if day in starts:
            earlier[day] = flows.copy()
        for period, weather in enumerate(day_weather(config.seed, day)):
            for village in villages:
                friends = min(3, len(village.residents) - 1) if day >= FRIENDS_AFTER_DAYS else 0
                village.period(period, weather, day * PERIODS + period, friends, flows)
        for offset in range(len(players)):  # rotate who reaches the stall and orders first
            players[(day + offset) % len(players)].visit(day, config.play_seconds, config.buy_chance, flows)
        for village in villages:
            village.spoil(flows)
        fills.append(sum(len(shelf) for v in villages for shelf in v.stall.values()) / len(villages))
        if day + 1 in wanted:
            rows.append(snapshot(day + 1, config, flows, earlier[max(0, day + 1 - WINDOW_DAYS)],
                                 fills, villages, players))
    return {"config": asdict(config), "unit": "raw", "villages": len(villages), "horizons": rows}


COLUMNS = ("players", "residents", "seed", "day", "side", "faucet_raw", "sink_raw", "net_raw",
           "faucet_to_sink", "recent_net_raw_per_day", "recent_faucet_to_sink", "gini",
           "masterwork", "legendary", "upper_share", "recent_upper_share", "stall_state", "flags")


def table_rows(reports):
    for report in reports:
        config = report["config"]
        for row in report["horizons"]:
            for side, values in row["economy"].items():
                maker = row["tiers"].get(side.removesuffix("s"), {})
                yield {"players": config["players"], "residents": config["residents"],
                       "seed": config["seed"], "day": row["day"], "side": side, **values,
                       **{k: maker.get(k, "") for k in COLUMNS[12:16]},
                       "stall_state": row["stall"]["state"], "flags": " ".join(row["flags"])}


def to_json(reports):
    return json.dumps({"reports": reports}, indent=2) + "\n"


def to_csv(reports):
    out = io.StringIO()
    writer = csv.DictWriter(out, COLUMNS, lineterminator="\n")
    writer.writeheader()
    writer.writerows(table_rows(reports))
    return out.getvalue()


def markdown_table(head, rows):
    lines = [head, ["---"] * len(head), *rows]
    return "\n".join("| " + " | ".join("n/a" if c is None else str(c) for c in line) + " |" for line in lines)


def to_markdown(reports):
    parts = []
    for report in reports:
        c = report["config"]
        parts.append(f"## {c['players']} players, {c['residents']} residents, seed {c['seed']}\n\n"
                     f"Values are raw-material units. Recent means the last {WINDOW_DAYS} days.")
        rows = report["horizons"]
        parts.append(markdown_table(
            ["Day", "Side", "Faucet", "Sink", "Net", "Faucet/sink", "Recent net/day", "Recent faucet/sink", "Gini"],
            [[row["day"], name, *side.values()] for row in rows for name, side in row["economy"].items()]))
        parts.append(markdown_table(
            ["Day", "Maker", "Standard", "Masterwork", "Legendary", "Upper-tier share", "Recent share"],
            [[row["day"], maker, *tiers.values()] for row in rows for maker, tiers in row["tiers"].items()]))
        parts.append(markdown_table(
            ["Day", "Mean stall fill", "Made/day", "Sold/day", "Discarded/day", "Practice share",
             "Largest maker gap", "Stall"],
            [[row["day"], f"{s['recent_mean_fill']}/{s['slots']}", s["recent_made_per_day"],
              s["recent_sold_per_day"], s["recent_discarded_per_day"], s["practice_share"],
              s["largest_maker_gap"], s["state"]] for row in rows for s in [row["stall"]]]))
        parts.append("\n".join(f"- Day {row['day']} flags: {', '.join(row['flags']) or 'none'}" for row in rows))
    return "\n\n".join(parts) + "\n"


def need(module):
    if importlib.util.find_spec(module) is None:
        raise ValueError(f"This export needs {module}, which is not installed. "
                         "The JSON, CSV and Markdown reports work without it.")


def chart_series(reports):
    """Net raw per scenario and side, for the charts."""
    return [{"name": f"{r['config']['players']}p/{r['config']['residents']}r {side}",
             "x": [row["day"] for row in r["horizons"]],
             "y": [row["economy"][side]["net_raw"] for row in r["horizons"]]}
            for r in reports for side in ("players", "residents")]


def to_html(reports):
    need("plotly")
    import plotly.graph_objects as go
    figure = go.Figure([go.Scatter(mode="lines+markers", **series) for series in chart_series(reports)])
    figure.update_layout(title="Raw material held", xaxis_title="World day", yaxis_title="Raw units")
    # Embed the library so the page makes no network request.
    return figure.to_html(include_plotlyjs=True, full_html=True)


def to_marimo(reports):
    need("marimo")
    need("plotly")
    return f"""import marimo

app = marimo.App()


@app.cell
def _():
    import json
    import marimo as mo
    import plotly.graph_objects as go
    series = json.loads({json.dumps(chart_series(reports))!r})
    return go, mo, series


@app.cell
def _(mo, series):
    pick = mo.ui.multiselect([s["name"] for s in series], value=[s["name"] for s in series], label="Series")
    pick
    return (pick,)


@app.cell
def _(go, pick, series):
    figure = go.Figure([go.Scatter(mode="lines+markers", **s) for s in series if s["name"] in pick.value])
    figure.update_layout(title="Raw material held", xaxis_title="World day", yaxis_title="Raw units")
    figure
    return


if __name__ == "__main__":
    app.run()
"""


EXPORTS = {"json": to_json, "csv": to_csv, "markdown": to_markdown, "html": to_html, "marimo": to_marimo}

_WIN_REPARSE_POINT_ATTR = 0x0400


def _is_symlink_or_reparse(path: Path) -> bool:
    """Return True if path is a symlink or a Windows NTFS junction/symlink reparse point."""
    if path.is_symlink():
        return True
    is_junction = getattr(os.path, "isjunction", None)
    if is_junction is not None:
        try:
            if is_junction(path):
                return True
        except OSError:
            pass
    if os.name == "nt":
        try:
            st = path.lstat()
        except OSError:
            return False
        if getattr(st, "st_file_attributes", 0) & _WIN_REPARSE_POINT_ATTR:
            tag = getattr(st, "st_reparse_tag", None)
            if tag is None:
                return True
            return tag in (
                getattr(stat, "IO_REPARSE_TAG_SYMLINK", 0xA000000C),
                getattr(stat, "IO_REPARSE_TAG_MOUNT_POINT", 0xA0000003),
            )
    return False


def validate_export_path(path: Path, *, overwrite: bool = False) -> None:
    """Reject symlink/reparse targets or ancestor dirs, and existing files unless overwrite=True."""
    if _is_symlink_or_reparse(path):
        raise OSError(f"refusing to write through symlink: {path}")
    ancestor = path.parent
    while True:
        if ancestor != path and _is_symlink_or_reparse(ancestor):
            raise OSError(f"refusing to write into symlink directory: {ancestor}")
        parent = ancestor.parent
        if parent == ancestor:
            break
        ancestor = parent
    if not path.is_absolute():
        ancestor = Path.cwd()
        while True:
            if _is_symlink_or_reparse(ancestor):
                raise OSError(f"refusing to write into symlink directory: {ancestor}")
            parent = ancestor.parent
            if parent == ancestor:
                break
            ancestor = parent
    if not overwrite and (path.exists() or path.is_symlink()):
        raise FileExistsError(f"Output file already exists: {path}")


def write_text_export(
    path: Path,
    text: str,
    *,
    overwrite: bool = False,
    create_parents: bool = False,
) -> None:
    """Write UTF-8 LF text atomically via a same-directory temp file, refusing symlinks."""
    validate_export_path(path, overwrite=overwrite)
    if create_parents:
        path.parent.mkdir(parents=True, exist_ok=True)
        validate_export_path(path, overwrite=overwrite)
    tmp_path: Path | None = None
    try:
        with tempfile.NamedTemporaryFile(
            mode="w",
            encoding="utf-8",
            newline="\n",
            dir=path.parent,
            prefix=f".{path.name}.",
            suffix=".tmp",
            delete=False,
        ) as handle:
            tmp_path = Path(handle.name)
            handle.write(text)
            handle.flush()
            os.fsync(handle.fileno())
        if _is_symlink_or_reparse(path):
            raise OSError(f"refusing to write through symlink: {path}")
        if overwrite:
            os.replace(tmp_path, path)
            tmp_path = None
        else:
            os.link(tmp_path, path)
    finally:
        if tmp_path is not None:
            try:
                tmp_path.unlink()
            except OSError:
                pass


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--days", type=int, default=365, help="last day to report, after days 30, 90 and 365 before it")
    parser.add_argument("--scenario", choices=[*SCENARIOS, "all"], help="preset player and resident counts")
    parser.add_argument("--players", type=int, help="default 16, or the scenario's count")
    parser.add_argument("--residents", type=int, help="default 16, or the scenario's count")
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--play-seconds", type=int, default=DEFAULT_PLAY_SECONDS, help="timed actions per player-day")
    parser.add_argument("--buy-chance", type=float, default=DEFAULT_BUY_CHANCE, help="stall purchase chance per player-day")
    parser.add_argument("--summary", action="store_true", help="print the Markdown tables (the default without an export)")
    for name in EXPORTS:
        parser.add_argument(f"--{name}", type=Path, metavar="FILE", help="new file, never overwritten")
    parser.add_argument("--fail-on-flags", action="store_true", help="exit 1 if the last horizon raises a flag")
    args = parser.parse_args(argv)
    names = [args.scenario] if args.scenario != "all" else list(SCENARIOS)
    chosen = {name: path for name in EXPORTS if (path := getattr(args, name))}
    try:
        reports = []
        for name in names:
            players, residents = SCENARIOS.get(name, (16, 16))
            reports.append(simulate(Config(
                days=args.days, seed=args.seed, play_seconds=args.play_seconds, buy_chance=args.buy_chance,
                players=players if args.players is None else args.players,
                residents=residents if args.residents is None else args.residents)))
        texts = {name: EXPORTS[name](reports) for name in chosen}
        for path in chosen.values():
            validate_export_path(path, overwrite=False)
        for name, path in chosen.items():
            write_text_export(path, texts[name], overwrite=False)
    except (OSError, ValueError, LedgerError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    if args.summary or not chosen:
        sys.stdout.write(to_markdown(reports))
    return int(args.fail_on_flags and any(r["horizons"][-1]["flags"] for r in reports))


if __name__ == "__main__":
    sys.exit(main())
