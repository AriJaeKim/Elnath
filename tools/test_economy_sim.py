"""Offline tests for economy_sim.py. The crate sources are read, never built."""
from collections import Counter
from contextlib import redirect_stderr, redirect_stdout
import csv
import errno
import io
import json
import os
from pathlib import Path
import random
import re
import stat
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import economy_sim as eco
sys.path.pop(0)

CRATES = Path(__file__).resolve().parents[1] / "crates"
SOURCES = {name: (CRATES / path).read_text(encoding="utf-8") for name, path in {
    "lib": "elnath_core/src/lib.rs", "items": "elnath_core/src/craft.rs",
    "content": "elnath_core/src/content.rs", "clock": "elnath_sim/src/clock.rs",
    "craft": "elnath_sim/src/craft.rs", "market": "elnath_sim/src/market.rs",
    "routine": "elnath_sim/src/routine.rs", "social": "elnath_sim/src/social.rs",
    "events": "elnath_sim/src/events.rs", "simulation": "elnath_sim/src/simulation.rs"}.items()}


def squash(text):
    return re.sub(r"\s+", " ", text)


class CrateRules(unittest.TestCase):
    """A changed game rule must fail here instead of leaving a stale forecast."""

    def test_named_constants_match(self):
        names = {
            "lib": ["TICKS_PER_SECOND"],
            "items": ["INVENTORY_SLOTS", "MAX_SKILL_LEVEL", "ATHLETICS_MM_PER_XP", "BASE_QUALITY",
                      "QUALITY_PER_LEVEL", "MAX_STREAK"],
            "content": ["CRAFT_TICKS", "ACTIVITY_SECONDS"],
            "clock": ["DAY_SECONDS", "WEATHER_PERIOD_SECONDS"],
            "craft": ["GATHER_TICKS", "GATHER_TICKS_PER_ATHLETICS_LEVEL", "BARTER_TICKS", "BARTER_COST",
                      "BUY_COST", "DOSE"],
            "market": ["SLOTS_PER_KIND", "SHELF_LIFE_DAYS", "RESERVED_SLOTS"],
            "routine": ["NEED_CAP", "QUALITY_PER_TRUST", "SHORTAGE_GIFT_TRUST", "SHORTAGE_GATHER_SCORE",
                        "GATHERING_SOCIAL_SCORE", "MAX_RESIDENT_SUPPLIES", "DAILY_SPOILAGE_BPS", "STALL_TAX_RAW"],
            "social": ["MAX_TRUST"],
            "events": ["SHORTAGE_PER_RESIDENT", "SHORTAGE_GIFT_RELIEF", "MAX_SHORTAGE"],
        }
        for source, constants in names.items():
            for name in constants:
                with self.subTest(name):
                    match = re.search(rf"\bconst {name}: \w+ = ([^;]+);", SOURCES[source])
                    self.assertIsNotNone(match)
                    text = re.sub(r" as \w+", "", match[1]).replace("/", "//")
                    value = eval(text, {"__builtins__": {}}, vars(eco))  # arithmetic from our own sources
                    self.assertEqual(value, getattr(eco, name))
        levels = re.search(r"const LEVEL_XP: [^=]+= \[([^\]]+)\]", SOURCES["items"])[1]
        self.assertEqual(tuple(map(int, levels.split(","))), eco.LEVEL_XP)
        self.assertIn("SHORTAGE_SECONDS: u64 = DAY_SECONDS;", SOURCES["events"])

    def test_day_phase_boundaries_match_the_clock(self):
        text = squash(SOURCES["clock"])
        for name, second in (("MORNING_SECOND", 60), ("DUSK_SECOND", 150), ("NIGHT_SECOND", 190)):
            with self.subTest(name):
                self.assertEqual(getattr(eco, name), second)
                self.assertIn(f"const {name}: u64 = {second};", text)
        self.assertIn("0..MORNING_SECOND => TimeOfDay::Dawn, MORNING_SECOND..MIDDAY_SECOND => TimeOfDay::Morning, "
                      "MIDDAY_SECOND..DUSK_SECOND => TimeOfDay::Midday, DUSK_SECOND..NIGHT_SECOND => TimeOfDay::Dusk, "
                      "_ => TimeOfDay::Night,", text)

    def test_rules_without_a_named_constant_match(self):
        for source, lines in {
            "routine": [
                "scores[Gather as usize] += 8; } else { scores[Work as usize] += 8;",
                "preferred_goal() as usize] += 9;", "trait_.preferred_goal() as usize] += 4;",
                "trade_goal() as usize] += 6;", "scores[purpose as usize] += 8;",
                "TimeOfDay::Dawn => scores[Gather as usize] += 8,",
                "TimeOfDay::Morning | TimeOfDay::Midday => scores[Work as usize] += 14,",
                "scores[Socialize as usize] += 12 + 2 * self.friends().min(3) as i32,",
                "TimeOfDay::Night => scores[Rest as usize] += 24,",
                "Weather::Breeze => scores[Explore as usize] += 3,",
                "scores[Gather as usize] -= 6; scores[Explore as usize] -= 6; "
                "scores[Socialize as usize] -= 4; scores[Work as usize] += 4; scores[Rest as usize] += 4;",
                "Weather::Storm => scores[Rest as usize] += 12,",
                "person.add_trust(2, clock.day);",
                "Work if self.supplies > 0 && room => { self.supplies -= 1;",
                "self.store(SELLER_NET_RAW as u16);",
                "SELLER_NET_RAW: usize = BUY_COST - STALL_TAX_RAW;",
            ],
            "market": ["open > behind.take(RESERVED_SLOTS).count()"],
            "content": ["Background::TravellingSmith => (ItemKind::Blade, 1)",
                        "Background::RiverPotter => (ItemKind::Pot, 2)",
                        "if shortage || day % 2 == 1 => (ItemKind::HerbalTonic, 0)",
                        "Background::HillFarmer => (ItemKind::WayfarerRation, 0)"],
            "clock": ["0x9E37_79B9_7F4A_7C15", "0xD1B5_4A32_D192_ED03", "0xBF58_476D_1CE4_E5B9",
                      "0x94D0_49BB_1331_11EB", "% 8 { 0..3 => severity.saturating_sub(1), 3..6 => severity,"],
            "simulation": ["WALK_MM_PER_SECOND: u64 = 2_250;"],
        }.items():
            text = squash(SOURCES[source])
            for line in lines:
                with self.subTest(line):
                    plain = text.replace("_", "").lower() if line.startswith("0x") else text
                    self.assertIn(line.replace("_", "").lower() if line.startswith("0x") else line, plain)

    def test_weather_drifts_one_step_and_covers_every_kind(self):
        seen = set()
        for day in range(200):
            row = eco.day_weather(42, day)
            self.assertEqual(len(row), eco.PERIODS)
            self.assertTrue(all(abs(a - b) <= 1 for a, b in zip(row, row[1:])))
            seen.update(row)
        self.assertEqual(seen, {eco.CLEAR, eco.BREEZE, eco.RAIN, eco.STORM})

    def test_tiers_and_orders(self):
        self.assertEqual([eco.tier(*x) for x in ((2, 5), (3, 2), (3, 3), (5, 4), (5, 5))],
                         [eco.STANDARD, eco.STANDARD, eco.MASTERWORK, eco.MASTERWORK, eco.LEGENDARY])
        self.assertEqual([eco.level(xp) for xp in (0, 2, 19, 20, 99)], [0, 1, 4, 5, 5])
        self.assertEqual(eco.daily_order("farmer", 2, False), ("WayfarerRation", 30))
        self.assertEqual(eco.daily_order("farmer", 2, True), ("HerbalTonic", 30))
        self.assertEqual(eco.daily_order("potter", 0, False), ("Pot", 58))


class Village(unittest.TestCase):
    def village(self):
        village = eco.Village(16, random.Random(1))
        ware = max(village.peers, key=lambda w: len(village.peers[w]))
        return village, village.peers[ware]

    def test_reserved_slots_wait_for_makers_with_fewer_pieces(self):
        village, peers = self.village()
        shelf = village.stall[peers[0].ware]
        flows = Counter()
        peers[0].made = 3
        peers[0].supplies = 50
        turns = 0
        while village.has_turn(peers[0], 0):
            village.stock(peers[0], 0, flows)
            turns += 1
        behind = min(eco.RESERVED_SLOTS, len(peers) - 1)
        self.assertEqual(turns, eco.SLOTS_PER_KIND - behind)
        self.assertTrue(village.has_turn(peers[1], 0))
        self.assertEqual(len(shelf), turns)

    def test_full_shelf_replaces_only_expired_pieces(self):
        village, peers = self.village()
        flows = Counter()
        for peer in peers:
            peer.supplies = 50
        for _ in range(eco.SLOTS_PER_KIND):
            village.stock(peers[0], 0, flows)
        peers[0].made = 0
        self.assertFalse(village.has_turn(peers[0], eco.SHELF_LIFE_PERIODS - 1))
        self.assertTrue(village.has_turn(peers[0], eco.SHELF_LIFE_PERIODS))
        village.stock(peers[0], eco.SHELF_LIFE_PERIODS, flows)
        self.assertEqual(flows["stall_discarded"], 1)
        self.assertEqual(len(village.stall[peers[0].ware]), eco.SLOTS_PER_KIND)

    def test_storms_keep_residents_indoors(self):
        resident = eco.Resident("farmer", random.Random(1))
        state = (12,) * 5, eco.GATHER, 3, 0
        after, gathers, _ = resident.run(state, 0, eco.STORM, False, False, 3, 0, False)
        self.assertEqual(gathers, 0)
        self.assertFalse(eco.OUTDOORS[resident.states[after][1]])

    def test_shortage_follows_a_storm_and_lapses_after_a_day(self):
        village, _ = self.village()
        village.advance_events(eco.STORM, 0)
        self.assertEqual(village.shortage, 0)
        village.advance_events(eco.RAIN, 1)
        self.assertEqual(village.shortage, 32)
        village.advance_events(eco.CLEAR, eco.PERIODS)
        self.assertEqual(village.shortage, 32)
        village.advance_events(eco.CLEAR, 1 + eco.PERIODS)
        self.assertEqual(village.shortage, 0)


class Forecast(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.year = eco.simulate(eco.Config(players=16, residents=64))

    def test_same_seed_same_bytes_and_other_seeds_differ(self):
        config = eco.Config(days=30, residents=20, players=5)
        first, second = ([eco.simulate(config)] for _ in range(2))
        for export in (eco.to_json, eco.to_csv, eco.to_markdown):
            self.assertEqual(export(first), export(second))
        self.assertNotEqual(first, [eco.simulate(eco.Config(days=30, residents=20, players=5, seed=43))])

    def test_horizons_are_prefixes_of_one_run(self):
        self.assertEqual([row["day"] for row in self.year["horizons"]], [30, 90, 365])
        short = eco.simulate(eco.Config(days=90, players=16, residents=64))
        self.assertEqual(short["horizons"], self.year["horizons"][:2])
        self.assertEqual(eco.report_days(7), [7])
        self.assertEqual(eco.report_days(400), [30, 90, 365, 400])

    def test_item_counts_balance(self):
        for row in self.year["horizons"]:
            f = row["flows"]
            self.assertEqual(sum(f[f"player_tier{g}"] for g in range(3)), f["player_made"])
            self.assertEqual(sum(f[f"resident_tier{g}"] for g in range(3)), f["resident_made"])
            stalled = f["resident_made"] - f["purchases"] - f["stall_discarded"]
            self.assertTrue(0 <= stalled <= 4 * 2 * eco.SLOTS_PER_KIND)
            pieces = (f["player_made"] + f["purchases"] - f["doses"] - f["commissions"] - f["crafted_gifts"])
            self.assertTrue(0 <= pieces <= 16 * eco.INVENTORY_SLOTS)
            self.assertLessEqual(f["commissions"], 64 * row["day"])

    def test_a_lost_item_is_an_error(self):
        with patch.object(eco.Player, "value", return_value=7), self.assertRaises(eco.LedgerError):
            eco.simulate(eco.Config(days=1))

    def test_spoilage_and_tax_match_the_crate(self):
        village = eco.Village(3, random.Random(1))
        flows = Counter()
        for resident, held in zip(village.residents, (7, 63, 64)):
            resident.supplies = held
        village.spoil(flows)
        self.assertEqual([r.supplies for r in village.residents], [7, 56, 56])
        self.assertEqual(flows["spoilage_lost"], 15)
        village.store(village.residents[1], 9, flows)
        self.assertEqual((village.residents[1].supplies, flows["supply_overflow"]), (64, 1))
        self.assertEqual(eco.DAILY_SPOILAGE_BPS * 8, 10_000)  # the crate's supplies >> 3
        for row in self.year["horizons"]:
            self.assertGreater(row["flows"]["purchases"], 0)
            self.assertEqual(row["destroyed_raw"]["market_tax"], row["flows"]["purchases"])

    def test_sinks_bound_the_stores(self):
        for seed in (7, 42, 99):
            for players in (0, 16):
                row = eco.simulate(eco.Config(players=players, residents=16, seed=seed))["horizons"][-1]
                self.assertLessEqual(row["largest_store"], eco.MAX_RESIDENT_SUPPLIES)
                self.assertGreater(row["destroyed_raw"]["store_spoilage"], 0)
                self.assertNotIn("RUNAWAY_INFLATION:residents", row["flags"])

    def test_village_stores_without_sinks_stay_near_the_old_rust_year(self):
        # Before the sinks: 5,600, 21,360 and 12,634 units on three seeds without a customer.
        for seed in (7, 42, 99):
            row = eco.simulate(eco.Config(players=0, residents=16, seed=seed, sinks=False))["horizons"][-1]
            self.assertTrue(5_600 <= row["economy"]["residents"]["net_raw"] <= 21_360, seed)
            self.assertEqual(row["economy"]["players"]["faucet_raw"], 0)
            self.assertIn("RUNAWAY_INFLATION:residents", row["flags"])

    def test_edge_populations(self):
        for config in (eco.Config(days=1, players=0, residents=1), eco.Config(days=31, players=3, residents=1),
                       eco.Config(days=8, players=2, residents=17, play_seconds=0),
                       eco.Config(days=20, players=9, residents=2, play_seconds=240, buy_chance=1)):
            with self.subTest(config):
                self.assertEqual(eco.simulate(config)["horizons"][-1]["day"], config.days)

    def test_period_cache_does_the_heavy_lifting(self):
        # A machine-independent guard for the one-second budget of a 64-resident year.
        calls = 0
        run = eco.Resident.run

        def counted(*args):
            nonlocal calls
            calls += 1
            return run(*args)

        with patch.object(eco.Resident, "run", counted):
            eco.simulate(eco.Config(players=16, residents=64))
        self.assertLess(calls, 0.2 * 365 * eco.PERIODS * 64)

    def test_gini(self):
        self.assertEqual(eco.gini([]), 0)
        self.assertEqual(eco.gini([0, 0]), 0)
        self.assertEqual(eco.gini([3, 3, 3]), 0)
        self.assertEqual(eco.gini([0, 0, 0, 8]), 0.75)

    def test_flags(self):
        def flags(net=0.0, rate=1.0, gini=0.0, upper=0.0, state="balanced", store=0):
            side = {"recent_net_raw_per_day": net, "recent_faucet_to_sink": rate, "gini": gini}
            tiers = {"recent_upper_share": upper}
            return eco.find_flags({"economy": {"players": side, "residents": side}, "largest_store": store,
                                   "tiers": {"player": tiers, "resident": tiers}, "stall": {"state": state}},
                                  eco.Config())
        self.assertEqual(flags(), [])
        self.assertEqual(flags(net=1, rate=1.1), [])
        self.assertIn("RUNAWAY_INFLATION:players", flags(net=1, rate=1.2))
        self.assertIn("RUNAWAY_INFLATION:players", flags(net=1, rate=None))
        self.assertIn("RUNAWAY_DEFLATION:residents", flags(net=-1, rate=0.8))
        self.assertIn("WEALTH_CONCENTRATION:players", flags(gini=0.7))
        self.assertIn("TIER_INFLATION:resident", flags(upper=0.6))
        self.assertIn("STALL_SOLD_OUT", flags(state="sold out"))
        self.assertIn("SUPPLY_CAP_REACHED", flags(store=eco.MAX_SUPPLIES))
        side = {"recent_net_raw_per_day": 0.0, "recent_faucet_to_sink": 1.0, "gini": 0.0}
        tiers = {"recent_upper_share": 0.0}
        row = {"economy": {"players": side, "residents": side}, "largest_store": 31,
               "tiers": {"player": tiers, "resident": tiers}, "stall": {"state": "balanced"}}
        self.assertNotIn("SUPPLY_CAP_REACHED", eco.find_flags(row, eco.Config(), supply_cap=32))
        self.assertIn("SUPPLY_CAP_REACHED", eco.find_flags({**row, "largest_store": 32}, eco.Config(), supply_cap=32))
        for bad_cap in (0, eco.MAX_SUPPLIES + 1, True, 32.0):
            with self.subTest(bad_cap=bad_cap), self.assertRaises(ValueError):
                eco.find_flags(row, eco.Config(), supply_cap=bad_cap)

    def test_config_is_strict(self):
        for bad in ({"days": 0}, {"days": 1.5}, {"days": True}, {"players": -1}, {"residents": 0},
                    {"residents": 257}, {"seed": -1}, {"seed": 1 << 64}, {"play_seconds": 241},
                    {"buy_chance": 1.1}, {"buy_chance": float("nan")}, {"buy_chance": "1"}, {"sinks": 1}):
            with self.subTest(bad), self.assertRaises(ValueError):
                eco.Config(**bad)


class CommandLine(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def main(self, *args):
        self.log = io.StringIO()
        with redirect_stdout(self.log), redirect_stderr(self.log):
            return eco.main(["--days", "3", *map(str, args)])

    def test_exports_and_no_overwrite(self):
        paths = {name: self.root / f"out.{name}" for name in ("json", "csv", "markdown")}
        args = [part for name, path in paths.items() for part in (f"--{name}", path)]
        self.assertEqual(self.main("--scenario", "all", *args), 0)
        self.assertEqual(self.log.getvalue(), "")
        report = json.loads(paths["json"].read_text(encoding="utf-8"))
        self.assertEqual([(r["config"]["players"], r["config"]["residents"]) for r in report["reports"]],
                         [(1, 16), (16, 16), (16, 64)])
        rows = list(csv.DictReader(io.StringIO(paths["csv"].read_text(encoding="utf-8"))))
        self.assertEqual(len(rows), 9)
        self.assertIn("64 residents", paths["markdown"].read_text(encoding="utf-8"))
        self.assertEqual(self.main("--json", paths["json"]), 2)

    def test_summary_flags_and_bad_input(self):
        self.assertEqual(self.main("--summary"), 0)
        self.assertIn("Day 3 flags: RUNAWAY_INFLATION", self.log.getvalue())
        self.assertEqual(self.main("--fail-on-flags"), 1)
        self.assertEqual(self.main("--residents", 0), 2)
        self.assertIn("residents must be", self.log.getvalue())

    def test_optional_exports_explain_a_missing_library(self):
        with patch("importlib.util.find_spec", return_value=None):
            for name, library in (("html", "plotly"), ("marimo", "marimo")):
                path = self.root / name
                self.assertEqual(self.main(f"--{name}", path), 2)
                self.assertIn(library, self.log.getvalue())
                self.assertFalse(path.exists())

    def test_marimo_notebook_is_valid_python(self):
        path = self.root / "notebook.py"
        with patch("importlib.util.find_spec", return_value=object()):
            self.assertEqual(self.main("--marimo", path), 0)
        text = path.read_text(encoding="utf-8")
        compile(text, str(path), "exec")
        self.assertIn("16p/16r residents", text)

    def test_cli_refuses_symlink_target_and_parent(self):
        target = self.root / "out.json"
        good = self.root / "good.csv"
        orig_is_symlink = Path.is_symlink

        # Refuses symlink target and writes neither file when another export is paired.
        def fake_target_symlink(self_path):
            return self_path == target or orig_is_symlink(self_path)

        with patch.object(Path, "is_symlink", fake_target_symlink):
            self.assertEqual(self.main("--csv", good, "--json", target), 2)
        self.assertIn("symlink", self.log.getvalue())
        self.assertFalse(good.exists())
        self.assertFalse(target.exists())

        # Refuses symlink parent / ancestor directory.
        link_dir = self.root / "link_dir"
        link_dir.mkdir()
        nested = link_dir / "nested" / "out.json"

        def fake_parent_symlink(self_path):
            return self_path == link_dir or orig_is_symlink(self_path)

        with patch.object(Path, "is_symlink", fake_parent_symlink):
            self.assertEqual(self.main("--json", link_dir / "out.json"), 2)
            self.assertIn("symlink directory", self.log.getvalue())
            with self.assertRaises(OSError):
                eco.write_text_export(nested, "{}\n", create_parents=True)
        self.assertFalse((link_dir / "nested").exists())

        # Refuses an existing normal directory nested beneath a symlink ancestor.
        existing_sub = link_dir / "existing" / "deeper"
        existing_sub.mkdir(parents=True)
        nested_existing = existing_sub / "out.json"
        with patch.object(Path, "is_symlink", fake_parent_symlink):
            self.assertEqual(self.main("--json", nested_existing), 2)
            self.assertIn("symlink directory", self.log.getvalue())
            with self.assertRaises(OSError):
                eco.write_text_export(nested_existing, "{}\n", overwrite=False)
            with self.assertRaises(OSError):
                eco.write_text_export(nested_existing, "{}\n", overwrite=True)
        self.assertFalse(nested_existing.exists())
        self.assertEqual(list(existing_sub.glob("*.tmp")), [])

    def test_validate_export_path_refuses_nested_windows_junction_ancestor(self):
        junction_dir = self.root / "junction_dir"
        existing_sub = junction_dir / "existing" / "leaf"
        existing_sub.mkdir(parents=True)
        target = existing_sub / "out.json"
        orig_lstat = Path.lstat
        mount_tag = getattr(stat, "IO_REPARSE_TAG_MOUNT_POINT", 0xA0000003)

        def fake_lstat(self_path):
            if self_path == junction_dir:
                return SimpleNamespace(
                    st_mode=stat.S_IFDIR,
                    st_file_attributes=eco._WIN_REPARSE_POINT_ATTR,
                    st_reparse_tag=mount_tag,
                )
            return orig_lstat(self_path)

        # Exercise the Windows lstat reparse-tag check even when os.path.isjunction returns False.
        with (
            patch.object(os, "name", "nt"),
            patch.object(os.path, "isjunction", return_value=False, create=True),
            patch.object(Path, "lstat", fake_lstat),
        ):
            with self.assertRaises(OSError) as ctx:
                eco.validate_export_path(target, overwrite=False)
            self.assertIn("symlink directory", str(ctx.exception))
            with self.assertRaises(OSError):
                eco.write_text_export(target, "{}\n", overwrite=False)
        self.assertFalse(target.exists())
        self.assertEqual(list(existing_sub.glob("*.tmp")), [])

        # Also exercise the os.path.isjunction branch on a nested existing directory.
        def fake_isjunction(path_like):
            return Path(path_like) == junction_dir

        with patch.object(os.path, "isjunction", side_effect=fake_isjunction, create=True):
            with self.assertRaises(OSError) as ctx:
                eco.validate_export_path(target, overwrite=True)
            self.assertIn("symlink directory", str(ctx.exception))

    def test_write_text_export_atomic_replace_and_cleanup(self):
        path = self.root / "atomic.json"
        eco.write_text_export(path, "first\n", overwrite=False)
        self.assertEqual(path.read_text(encoding="utf-8"), "first\n")
        with self.assertRaises(FileExistsError):
            eco.write_text_export(path, "second\n", overwrite=False)
        with patch.object(os, "replace", side_effect=OSError("disk full")):
            with self.assertRaises(OSError):
                eco.write_text_export(path, "second\n", overwrite=True)
        self.assertEqual(path.read_text(encoding="utf-8"), "first\n")
        self.assertEqual(list(self.root.glob("*.tmp")), [])
        eco.write_text_export(path, "second\n", overwrite=True)
        self.assertEqual(path.read_text(encoding="utf-8"), "second\n")
        self.assertEqual(list(self.root.glob("*.tmp")), [])

    def test_write_text_export_no_overwrite_fails_closed_when_hard_link_unsupported(self):
        path = self.root / "no_link.json"
        err = OSError(errno.EOPNOTSUPP, "hard links not supported")
        with patch.object(os, "link", side_effect=err):
            with self.assertRaises(OSError) as ctx:
                eco.write_text_export(path, "payload\n", overwrite=False)
        self.assertEqual(ctx.exception.errno, errno.EOPNOTSUPP)
        self.assertFalse(path.exists())
        self.assertEqual(list(self.root.glob("*.tmp")), [])


if __name__ == "__main__":
    unittest.main()
