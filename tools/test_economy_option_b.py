"""Offline stdlib tests for economy_option_b.py. No Rust builds or edits."""
from collections import Counter
from contextlib import redirect_stderr, redirect_stdout
import csv
import io
import json
from pathlib import Path
import random
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import economy_option_b as opt_b
import economy_sim as eco
sys.path.pop(0)


class TestOptionBArithmetic(unittest.TestCase):
    def test_policy_validation_rejects_invalid_and_non_integer_values(self):
        for bad in (
            {"name": ""},
            {"name": "   "},
            {"supply_cap": eco.AMPLE - 1},
            {"supply_cap": eco.MAX_SUPPLIES + 1},
            {"supply_cap": 64.0},
            {"supply_cap": True},
            {"spoilage_bps": -1},
            {"spoilage_bps": opt_b.BPS_DENOM + 1},
            {"spoilage_bps": 500.5},
            {"upkeep_raw": -1},
            {"upkeep_raw": 1.0},
            {"stall_tax_raw": -1},
            {"stall_tax_raw": eco.BUY_COST},
            {"stall_tax_raw": False},
        ):
            kwargs = {"name": "ok", "supply_cap": 64, "spoilage_bps": 500, "upkeep_raw": 0, "stall_tax_raw": 1}
            kwargs.update(bad)
            with self.subTest(bad), self.assertRaises(ValueError):
                opt_b.OptionBPolicy(**kwargs)

    def test_store_step_exact_integer_conservation(self):
        policy = opt_b.CANDIDATES_BY_NAME["cap_64_spoilage_1250bps_tax_1"]
        for supplies in range(policy.supply_cap + 1):
            for incoming in range(10):
                after, kept, overflow = opt_b.store_step(supplies, incoming, policy)
                self.assertIs(type(after), int)
                self.assertIs(type(kept), int)
                self.assertIs(type(overflow), int)
                self.assertEqual(after, supplies + kept)
                self.assertEqual(kept + overflow, incoming)
                self.assertTrue(0 <= after <= policy.supply_cap)
        with self.assertRaises(ValueError):
            opt_b.store_step(-1, 1, policy)
        with self.assertRaises(ValueError):
            opt_b.store_step(0, -1, policy)

    def test_daily_sink_step_exact_integer_conservation_and_monotonicity(self):
        for policy in opt_b.CANDIDATES:
            prev_remaining = -1
            for supplies in range(policy.supply_cap + 1):
                remaining, spoiled, upkeep = opt_b.daily_sink_step(supplies, policy)
                self.assertIs(type(remaining), int)
                self.assertIs(type(spoiled), int)
                self.assertIs(type(upkeep), int)
                self.assertEqual(remaining + spoiled + upkeep, supplies)
                self.assertTrue(0 <= remaining <= supplies)
                self.assertGreaterEqual(remaining, prev_remaining)
                prev_remaining = remaining
        with self.assertRaises(ValueError):
            opt_b.daily_sink_step(-1, opt_b.CANDIDATES[0])

    def test_exact_shift_matches_basis_point_division_over_all_u16(self):
        p_1250 = opt_b.CANDIDATES_BY_NAME["cap_64_spoilage_1250bps_tax_1"]
        p_625 = opt_b.CANDIDATES_BY_NAME["cap_64_spoilage_625bps_tax_1"]
        p_500 = opt_b.CANDIDATES_BY_NAME["cap_96_spoilage_5pct_tax_1"]
        self.assertEqual(p_1250.exact_shift, 3)
        self.assertEqual(p_625.exact_shift, 4)
        self.assertIsNone(p_500.exact_shift)
        for supplies in range(eco.MAX_SUPPLIES + 1):
            _, spoiled_1250, _ = opt_b.daily_sink_step(supplies, p_1250)
            self.assertEqual(spoiled_1250, supplies >> 3)
            _, spoiled_625, _ = opt_b.daily_sink_step(supplies, p_625)
            self.assertEqual(spoiled_625, supplies >> 4)

    def test_candidate_catalog_contains_required_named_policies(self):
        names = set(opt_b.CANDIDATES_BY_NAME)
        for required in (
            "cap_96_spoilage_5pct_tax_1",
            "cap_64_upkeep_2_tax_1",
            "cap_80_spoilage_3pct_upkeep_1_tax_1",
            "cap_64_spoilage_625bps_tax_1",
            "cap_80_spoilage_750bps_tax_1",
            "cap_80_spoilage_1000bps_tax_1",
            "cap_64_spoilage_1250bps_tax_1",
        ):
            self.assertIn(required, names)


class TestBaselineParityAndConservation(unittest.TestCase):
    def test_unbounded_baseline_matches_economy_sim_exactly(self):
        for scenario in opt_b.DEFAULT_SCENARIOS:
            players, residents = eco.SCENARIOS[scenario]
            cfg = eco.Config(days=365, players=players, residents=residents, seed=42, sinks=False)
            base = eco.simulate(cfg)
            wrapped = opt_b.simulate_option_b(cfg, opt_b.BASELINE_POLICY, horizons=(30, 90, 365))
            self.assertEqual(len(base["horizons"]), len(wrapped["horizons"]))
            for b_row, w_row in zip(base["horizons"], wrapped["horizons"]):
                with self.subTest(scenario=scenario, day=b_row["day"]):
                    self.assertEqual(w_row["economy"], b_row["economy"])
                    self.assertEqual(w_row["tiers"], b_row["tiers"])
                    self.assertEqual(w_row["stall"], b_row["stall"])
                    self.assertEqual(w_row["largest_store"], b_row["largest_store"])
                    self.assertEqual(w_row["flags"], b_row["flags"])
                    for key, value in b_row["flows"].items():
                        if key in ("spoilage_lost", "market_tax_burned"):
                            self.assertEqual(value, 0, key)
                            continue
                        self.assertEqual(w_row["flows"][key], value, key)

    def test_every_day_conservation_on_all_candidates(self):
        cfg = eco.Config(days=90, players=16, residents=64, seed=42)
        for policy in opt_b.CANDIDATES:
            with self.subTest(policy.name):
                report = opt_b.simulate_option_b(cfg, policy, horizons=(30, 90), check_every_day=True)
                self.assertEqual([h["day"] for h in report["horizons"]], [30, 90])

    def test_conservation_raises_on_lost_raw_or_cap_breach(self):
        policy = opt_b.CANDIDATES_BY_NAME["cap_64_spoilage_1250bps_tax_1"]
        with patch.object(opt_b.OptionBPlayer, "value", return_value=7), self.assertRaises(eco.LedgerError):
            opt_b.simulate_option_b(eco.Config(days=1), policy, horizons=(1,))

        village = opt_b.OptionBVillage(1, random.Random(1), policy)
        village.residents[0].supplies = policy.supply_cap + 1
        with self.assertRaises(eco.LedgerError):
            opt_b.verify_conservation(1, Counter(), [village], [], policy)

    def test_stall_tax_splits_buy_cost_without_changing_player_cost(self):
        policy = opt_b.CANDIDATES_BY_NAME["cap_64_spoilage_1250bps_tax_1"]
        village = opt_b.OptionBVillage(1, random.Random(7), policy)
        seller = village.residents[0]
        seller.supplies = 10
        flows = Counter({
            "player_gathered": 0, "player_made": 0, "barters": 0, "doses": 0, "commissions": 0,
            "crafted_gifts": 0, "relief_gifts": 0, "help": 0, "purchases": 0, "trust_earned": 0,
            "trust_wasted": 0, "resident_gathered": 10, "resident_made": 0, "resident_practice": 0,
            "stall_discarded": 0, "supply_overflow": 0, "daily_spoilage": 0, "daily_upkeep": 0,
            "stall_tax": 0, "buy_attempts": 0, "buy_successes": 0, "buy_blocked_stock": 0,
            "buy_blocked_pack": 0, "buy_blocked_time": 0,
            **{f"{m}_tier{g}": 0 for m in ("player", "resident") for g in range(3)},
        })
        village.stock(seller, 0, flows)
        player = opt_b.OptionBPlayer(0, village, random.Random(7), policy)
        player.ticks = eco.DEFAULT_PLAY_SECONDS * eco.TICKS_PER_SECOND
        player.raw["Reed"] = 3
        flows["player_gathered"] += 3
        player.buy(flows)
        self.assertEqual(flows["purchases"], 1)
        self.assertEqual(flows["stall_tax"], 1)
        self.assertEqual(seller.supplies, 10 - 1 + (eco.BUY_COST - 1))
        self.assertEqual(sum(player.raw.values()), 0)
        self.assertEqual(len(player.pieces), 1)
        opt_b.verify_conservation(1, flows, [village], [player], policy)

    def test_same_seed_reproducible_and_other_seeds_differ(self):
        policy = (opt_b.CANDIDATES_BY_NAME["cap_64_spoilage_1250bps_tax_1"],)
        first = opt_b.evaluate_all(policy, scenarios=("solo",), seeds=(42,), horizons=(30,))
        second = opt_b.evaluate_all(policy, scenarios=("solo",), seeds=(42,), horizons=(30,))
        for exporter in (opt_b.to_json, opt_b.to_csv, opt_b.to_markdown):
            self.assertEqual(exporter(first), exporter(second))
        other = opt_b.evaluate_all(policy, scenarios=("solo",), seeds=(99,), horizons=(30,))
        self.assertNotEqual(first, other)

    def test_zero_player_autonomous_village_stays_bounded(self):
        policy = opt_b.CANDIDATES_BY_NAME["cap_64_spoilage_1250bps_tax_1"]
        for seed in opt_b.DEFAULT_SEEDS:
            cfg = eco.Config(days=365, players=0, residents=16, seed=seed)
            row = opt_b.simulate_option_b(cfg, policy, horizons=(365,))["horizons"][-1]
            res = row["economy"]["residents"]
            self.assertLessEqual(res["faucet_to_sink"], opt_b.MAX_FAUCET_TO_SINK)
            self.assertLessEqual(res["gini"], opt_b.MAX_RESIDENT_GINI)
            self.assertEqual(row["destroyed_raw"]["store_overflow"], 0)
            self.assertFalse(any(flag.startswith("RUNAWAY_") for flag in row["flags"]))


class TestOptionBFullMatrix(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.winner_policy = opt_b.CANDIDATES_BY_NAME["cap_64_spoilage_1250bps_tax_1"]
        cls.winner_eval = opt_b.evaluate_policy(cls.winner_policy)

    def test_winning_candidate_passes_365_and_1000_day_matrix(self):
        gates = self.winner_eval["gates"]
        self.assertTrue(gates["conservation_pass"])
        self.assertTrue(gates["inflation_pass"])
        self.assertTrue(gates["gini_pass"])
        self.assertTrue(gates["affordability_pass"])
        self.assertTrue(gates["all_gates_pass"])
        self.assertEqual(len(self.winner_eval["runs"]), 9)  # 3 scenarios * 3 seeds
        for horizon in ("365", "1000"):
            h = self.winner_eval["horizons"][horizon]
            self.assertLessEqual(h["max_resident_faucet_to_sink"], opt_b.MAX_FAUCET_TO_SINK)
            self.assertLessEqual(h["max_all_faucet_to_sink"], opt_b.MAX_FAUCET_TO_SINK)
            self.assertLessEqual(h["max_player_faucet_to_sink"], opt_b.MAX_FAUCET_TO_SINK)
            self.assertLessEqual(h["max_resident_gini"], opt_b.MAX_RESIDENT_GINI)
            self.assertEqual(h["min_craft_rate"], 1.0)
            self.assertEqual(h["min_buy_rate"], 1.0)
            self.assertEqual(h["total_overflow"], 0)
            self.assertEqual(h["min_active_sink_share"], 1.0)
            self.assertEqual(h["runaway_flags"], [])
            self.assertGreaterEqual(h["min_store"], 1)
            self.assertLess(h["max_store"], self.winner_policy.supply_cap)

    def test_reference_candidates_fail_expected_gates_on_365_days(self):
        evals = [
            opt_b.evaluate_policy(opt_b.CANDIDATES_BY_NAME[name], horizons=(365,))
            for name in (
                "cap_96_spoilage_5pct_tax_1",
                "cap_64_upkeep_2_tax_1",
                "cap_80_spoilage_3pct_upkeep_1_tax_1",
                "cap_64_spoilage_1250bps_tax_1",
            )
        ]
        by_name = {ev["policy"]["name"]: ev for ev in evals}
        self.assertFalse(by_name["cap_96_spoilage_5pct_tax_1"]["gates"]["inflation_pass"])
        self.assertTrue(by_name["cap_96_spoilage_5pct_tax_1"]["gates"]["gini_pass"])
        self.assertTrue(by_name["cap_64_upkeep_2_tax_1"]["gates"]["inflation_pass"])
        self.assertFalse(by_name["cap_64_upkeep_2_tax_1"]["gates"]["gini_pass"])
        self.assertFalse(by_name["cap_80_spoilage_3pct_upkeep_1_tax_1"]["gates"]["inflation_pass"])
        self.assertFalse(by_name["cap_80_spoilage_3pct_upkeep_1_tax_1"]["gates"]["gini_pass"])
        winner = opt_b.select_winner(evals)
        self.assertIsNotNone(winner)
        self.assertEqual(winner["policy"]["name"], "cap_64_spoilage_1250bps_tax_1")


class TestOptionBCommandLine(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def run_cli(self, *args):
        self.log = io.StringIO()
        with redirect_stdout(self.log), redirect_stderr(self.log):
            return opt_b.main([*map(str, args)])

    def test_cli_exports_json_csv_markdown_and_no_overwrite(self):
        paths = {name: self.root / f"out.{name}" for name in ("json", "csv", "markdown")}
        args = [
            "--horizons", "30",
            "--scenarios", "solo,seats16",
            "--seeds", "42",
            "--candidate", "cap_64_spoilage_1250bps_tax_1",
            *[part for name, path in paths.items() for part in (f"--{name}", path)],
        ]
        self.assertEqual(self.run_cli(*args), 0)
        self.assertEqual(self.log.getvalue(), "")
        data = json.loads(paths["json"].read_text(encoding="utf-8"))
        self.assertEqual(data["scenarios"], ["solo", "seats16"])
        rows = list(csv.DictReader(io.StringIO(paths["csv"].read_text(encoding="utf-8"))))
        self.assertEqual(len(rows), 2)
        self.assertIn("cap_64_spoilage_1250bps_tax_1", paths["markdown"].read_text(encoding="utf-8"))
        # Must not overwrite an existing export file.
        self.assertEqual(self.run_cli("--horizons", "30", "--scenarios", "solo", "--seeds", "42",
                                      "--candidate", "cap_64_spoilage_1250bps_tax_1", "--json", paths["json"]), 2)

    def test_cli_summary_bad_input_and_fail_on_no_winner(self):
        code = self.run_cli(
            "--horizons", "365", "--scenarios", "crowd64", "--seeds", "42",
            "--candidate", "cap_64_upkeep_2_tax_1", "--summary", "--fail-on-no-winner",
        )
        self.assertEqual(code, 1)
        self.assertIn("FAIL(gini)", self.log.getvalue())

        code_pass = self.run_cli(
            "--horizons", "365", "--scenarios", "crowd64", "--seeds", "42",
            "--candidate", "cap_64_spoilage_1250bps_tax_1", "--summary", "--fail-on-no-winner",
        )
        self.assertEqual(code_pass, 0)
        self.assertIn("Winner: `cap_64_spoilage_1250bps_tax_1`", self.log.getvalue())

        for bad in (
            ("--scenarios", "unknown"),
            ("--horizons", "0"),
            ("--horizons", "abc"),
            ("--seeds", "-5"),
        ):
            with self.subTest(bad):
                self.assertEqual(self.run_cli(*bad), 2)

    def test_import_does_not_leak_tools_dir_into_sys_path(self):
        """Importing economy_option_b by file path must not leave tools/ on sys.path."""
        script_path = Path(__file__).resolve().parent / "economy_option_b.py"
        probe = (
            "import importlib.util, pathlib, sys; "
            f"p = pathlib.Path({str(script_path)!r}); "
            "tools_dir = str(p.parent); "
            "assert tools_dir not in sys.path, sys.path; "
            "spec = importlib.util.spec_from_file_location('economy_option_b_probe', p); "
            "mod = importlib.util.module_from_spec(spec); "
            "spec.loader.exec_module(mod); "
            "assert tools_dir not in sys.path, f'leaked {tools_dir} into {sys.path}'"
        )
        proc = subprocess.run(
            [sys.executable, "-I", "-B", "-c", probe],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)

    def test_cli_refuses_symlink_exports(self):
        out_path = self.root / "linked.json"
        with patch.object(Path, "is_symlink", return_value=True):
            code = self.run_cli(
                "--horizons", "30", "--scenarios", "solo", "--seeds", "42",
                "--candidate", "cap_64_spoilage_1250bps_tax_1", "--json", out_path,
            )
        self.assertEqual(code, 2)
        self.assertIn("symlink", self.log.getvalue())
        self.assertFalse(out_path.exists())


if __name__ == "__main__":
    unittest.main()
