"""Offline unit tests for tools/economy_report.py."""
from __future__ import annotations

from collections import Counter
from contextlib import redirect_stderr, redirect_stdout
import io
import json
import os
from pathlib import Path
import random
import re
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import economy_report as er
import economy_sim as eco
sys.path.pop(0)


class EconomyReportTests(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def run_cli(self, *args: str) -> tuple[int, str, str]:
        out, err = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            code = er.main(list(args))
        return code, out.getvalue(), err.getvalue()

    def test_baseline_matches_economy_sim_exactly(self):
        """BASELINE_POLICY must match economy_sim.simulate without the sinks on every reported metric."""
        cfg = eco.Config(days=90, players=16, residents=16, seed=42, sinks=False)
        ref = eco.simulate(cfg)
        got = er.simulate_policy(cfg, er.BASELINE_POLICY)
        self.assertEqual(len(ref["horizons"]), len(got["horizons"]))
        for r_row, g_row in zip(ref["horizons"], got["horizons"]):
            self.assertEqual(r_row["day"], g_row["day"])
            self.assertEqual(r_row["economy"], g_row["economy"])
            self.assertEqual(r_row["tiers"], g_row["tiers"])
            self.assertEqual(r_row["stall"], g_row["stall"])
            self.assertEqual(r_row["largest_store"], g_row["largest_store"])
            self.assertEqual(r_row["flags"], g_row["flags"])
            for k, v in r_row["created_raw"].items():
                self.assertEqual(g_row["created_raw"][k], v)
            for k, v in r_row["destroyed_raw"].items():
                self.assertEqual(g_row["destroyed_raw"][k], v)

    def test_candidate_matrix_clears_resident_runaway_inflation(self):
        """Baseline raises RUNAWAY_INFLATION:residents; all 5 candidates resolve it cleanly."""
        study = er.run_study(days=365, seed=42, scenario="seats16", include_sensitivity=False)
        rows = study["matrix"]
        self.assertEqual(len(rows), 6)
        base = rows[0]
        self.assertEqual(base["policy_id"], "baseline")
        self.assertIn("RUNAWAY_INFLATION:residents", base["flags"])
        self.assertGreater(base["resident_stockpile_ceiling"], 500)

        policies_by_id = {p["id"]: p for p in study["policies"]}
        passing_count = 0
        for row in rows[1:]:
            with self.subTest(policy=row["policy_id"]):
                cap = policies_by_id[row["policy_id"]]["store_cap_raw"]
                self.assertNotIn("RUNAWAY_INFLATION:residents", row["flags"])
                self.assertLessEqual(row["resident_stockpile_ceiling"], cap)
                self.assertLessEqual(row["resident_recent_faucet_to_sink"], eco.RUNAWAY_RATIO)
                self.assertEqual(row["stall_state"], "balanced")
                self.assertGreaterEqual(row["affordability_pct"], 95.0)
                if row["gates"]["passes_all"]:
                    passing_count += 1

        self.assertGreaterEqual(passing_count, 4)
        self.assertTrue(study["recommendation"]["passes_all_gates"])
        self.assertNotEqual(study["recommendation"]["recommended_policy_id"], "baseline")

    def test_stop_gather_at_cap_prevents_overflow_without_players(self):
        """Without players, stop_gather_at_cap halts gathering at the cap with zero overflow."""
        cfg = eco.Config(days=90, players=0, residents=16, seed=42)
        policy = er.Policy(id="stop40", label="Stop 40", store_cap_raw=40, stop_gather_at_cap=True)
        report = er.simulate_policy(cfg, policy)
        final = report["horizons"][-1]
        self.assertLessEqual(final["largest_store"], 40)
        self.assertEqual(final["destroyed_raw"]["store_overflow"], 0)
        self.assertNotIn("RUNAWAY_INFLATION:residents", final["flags"])

    def test_each_sink_mechanism_is_exercised_and_conserved(self):
        cfg = eco.Config(days=60, players=8, residents=16, seed=42)
        for policy, expected_sink_key in (
            (er.CANDIDATE_POLICIES[0], "store_overflow"),
            (er.CANDIDATE_POLICIES[2], "workshop_upkeep"),
            (er.CANDIDATE_POLICIES[2], "market_tax"),
            (er.CANDIDATE_POLICIES[3], "store_spoilage"),
            (er.CANDIDATE_POLICIES[4], "practice_materials"),
        ):
            with self.subTest(policy=policy.id, sink=expected_sink_key):
                rep = er.simulate_policy(cfg, policy)
                self.assertGreater(rep["horizons"][-1]["destroyed_raw"][expected_sink_key], 0)

        # Ledger conservation catches tampered holdings.
        with patch.object(er.PolicyPlayer, "value", return_value=999), self.assertRaises(eco.LedgerError):
            er.simulate_policy(eco.Config(days=2, players=2, residents=4, seed=42), er.CANDIDATE_POLICIES[2])

    def test_determinism_and_seed_sensitivity(self):
        s1 = er.run_study(days=45, seed=42, scenario="solo", include_sensitivity=False)
        s2 = er.run_study(days=45, seed=42, scenario="solo", include_sensitivity=False)
        s3 = er.run_study(days=45, seed=7, scenario="solo", include_sensitivity=False)
        self.assertEqual(s1["matrix"], s2["matrix"])
        self.assertEqual(s1["recommendation"], s2["recommendation"])
        self.assertEqual(er.render_markdown(s1), er.render_markdown(s2))
        self.assertNotEqual(s1["matrix"], s3["matrix"])

    def test_policy_validation(self):
        bad_kwargs = (
            {"store_cap_raw": 0},
            {"store_cap_raw": eco.MAX_SUPPLIES + 1},
            {"store_cap_raw": True},
            {"stop_gather_at_cap": 1},
            {"daily_upkeep_raw": -1},
            {"market_tax_raw": 3, "buy_cost_raw": 3},
            {"daily_spoilage_rate": -0.1},
            {"daily_spoilage_rate": 1.5},
            {"daily_spoilage_rate": float("nan")},
            {"daily_spoilage_bps": -1},
            {"daily_spoilage_bps": er.BPS_DENOM + 1},
            {"daily_spoilage_bps": 12.5},
            {"daily_spoilage_bps": True},
            {"daily_spoilage_bps": 500, "daily_spoilage_rate": 0.05},
            {"practice_spend_every": -2},
            {"buy_cost_raw": 0},
        )
        for kwargs in bad_kwargs:
            with self.subTest(kwargs=kwargs), self.assertRaises(ValueError):
                er.Policy(id="bad", label="Bad", **kwargs)

    def test_supply_cap_reached_triggers_for_capped_policy(self):
        """Capped policies must raise SUPPLY_CAP_REACHED when largest_store hits store_cap_raw."""
        cfg = eco.Config(days=30, players=1, residents=16, seed=42, sinks=False)
        cap32 = er.CANDIDATE_POLICIES[0]
        self.assertEqual(cap32.id, "cap_32_overflow")
        report = er.simulate_policy(cfg, cap32)
        final = report["horizons"][-1]
        self.assertEqual(final["largest_store"], cap32.store_cap_raw)
        self.assertIn("SUPPLY_CAP_REACHED", final["flags"])

        # Boundary check on find_flags_policy directly.
        side = {"recent_net_raw_per_day": 0.0, "recent_faucet_to_sink": 1.0, "gini": 0.0}
        tiers = {"recent_upper_share": 0.0}
        base_row = {
            "economy": {"players": side, "residents": side},
            "tiers": {"player": tiers, "resident": tiers},
            "stall": {"state": "balanced"},
            "largest_store": cap32.store_cap_raw - 1,
        }
        self.assertNotIn("SUPPLY_CAP_REACHED", er.find_flags_policy(base_row, cfg, cap32))
        at_cap_row = {**base_row, "largest_store": cap32.store_cap_raw}
        self.assertIn("SUPPLY_CAP_REACHED", er.find_flags_policy(at_cap_row, cfg, cap32))

    def test_implemented_policy_matches_economy_sim_with_sinks_exactly(self):
        """IMPLEMENTED_POLICY (integer bps) matches economy_sim.simulate(sinks=True) on every metric."""
        cfg = eco.Config(days=90, players=16, residents=16, seed=42, sinks=True)
        ref = eco.simulate(cfg)
        got = er.simulate_policy(cfg, er.IMPLEMENTED_POLICY)
        self.assertEqual(len(ref["horizons"]), len(got["horizons"]))
        for r_row, g_row in zip(ref["horizons"], got["horizons"]):
            self.assertEqual(r_row["day"], g_row["day"])
            self.assertEqual(r_row["economy"], g_row["economy"])
            self.assertEqual(r_row["tiers"], g_row["tiers"])
            self.assertEqual(r_row["stall"], g_row["stall"])
            self.assertEqual(r_row["largest_store"], g_row["largest_store"])
            self.assertEqual(r_row["flags"], g_row["flags"])
            for k, v in r_row["created_raw"].items():
                self.assertEqual(g_row["created_raw"][k], v)
            for k, v in r_row["destroyed_raw"].items():
                self.assertEqual(g_row["destroyed_raw"][k], v)

        # CLI --include-implemented appends the live Rust policy row and adapts the note.
        code, stdout, stderr = self.run_cli(
            "--days", "30", "--scenario", "solo", "--no-sensitivity",
            "--include-implemented", "--summary",
        )
        self.assertEqual(code, 0, stderr)
        self.assertIn("`cap_64_spoilage_1250bps_tax_1`", stdout)
        self.assertIn("included above using exact integer basis-point spoilage", stdout)
        match = re.search(r"```json\n(.*?)\n```", stdout, re.S)
        self.assertIsNotNone(match)
        embedded = json.loads(match.group(1))
        self.assertEqual(len(embedded["matrix"]), 7)
        self.assertEqual(embedded["matrix"][-1]["policy_id"], "cap_64_spoilage_1250bps_tax_1")

    def test_economy_sim_snapshot_uses_active_supply_cap_for_flags(self):
        """economy_sim.snapshot() raises SUPPLY_CAP_REACHED at 64 with sinks=True and 65,535 with sinks=False."""
        def snapshot_flags(store: int, *, sinks: bool) -> list[str]:
            cfg = eco.Config(days=1, players=0, residents=1, seed=42, sinks=sinks)
            village = eco.Village(1, random.Random(1), sinks=sinks)
            village.residents[0].supplies = store
            flows = Counter({"resident_gathered": store})
            row = eco.snapshot(1, cfg, flows, Counter(), [0], [village], [])
            return row["flags"]

        self.assertNotIn("SUPPLY_CAP_REACHED", snapshot_flags(eco.MAX_RESIDENT_SUPPLIES - 1, sinks=True))
        self.assertIn("SUPPLY_CAP_REACHED", snapshot_flags(eco.MAX_RESIDENT_SUPPLIES, sinks=True))
        self.assertNotIn("SUPPLY_CAP_REACHED", snapshot_flags(eco.MAX_RESIDENT_SUPPLIES, sinks=False))
        self.assertIn("SUPPLY_CAP_REACHED", snapshot_flags(eco.MAX_SUPPLIES, sinks=False))

    def test_cli_atomic_overwrite_and_symlink_refusal(self):
        """--overwrite writes atomically via temp+os.replace without truncating on error, and refuses symlinks."""
        md_path = self.root / "study.md"
        md_path.write_text("ORIGINAL CONTENT\n", encoding="utf-8")

        # Simulated failure in os.replace leaves original intact and cleans up temp files.
        with patch.object(os, "replace", side_effect=OSError("simulated replace failure")):
            code, _, err = self.run_cli(
                "--days", "30", "--scenario", "solo", "--no-sensitivity",
                "--markdown", str(md_path), "--overwrite",
            )
        self.assertEqual(code, 2)
        self.assertIn("simulated replace failure", err)
        self.assertEqual(md_path.read_text(encoding="utf-8"), "ORIGINAL CONTENT\n")
        self.assertEqual(list(self.root.glob("*.tmp")), [])

        # Symlink targets are refused both with and without --overwrite.
        for extra in ((), ("--overwrite",)):
            with self.subTest(extra=extra), patch.object(Path, "is_symlink", return_value=True):
                code_sym, _, err_sym = self.run_cli(
                    "--days", "30", "--scenario", "solo", "--no-sensitivity",
                    "--markdown", str(md_path), *extra,
                )
            self.assertEqual(code_sym, 2)
            self.assertIn("symlink", err_sym)
            self.assertEqual(md_path.read_text(encoding="utf-8"), "ORIGINAL CONTENT\n")

    def test_cli_exports_embedded_json_and_overwrite_guard(self):
        md_path = self.root / "study.md"
        json_path = self.root / "study.json"
        code, stdout, stderr = self.run_cli(
            "--days", "30", "--scenario", "solo", "--no-sensitivity",
            "--markdown", str(md_path), "--json", str(json_path),
        )
        self.assertEqual(code, 0, stderr)
        self.assertEqual(stdout, "")

        md_text = md_path.read_text(encoding="utf-8")
        self.assertIn("Candidate Policy Matrix", md_text)
        match = re.search(r"```json\n(.*?)\n```", md_text, re.S)
        self.assertIsNotNone(match)
        embedded = json.loads(match.group(1))
        full = json.loads(json_path.read_text(encoding="utf-8"))
        self.assertEqual(embedded["recommendation"], full["recommendation"])
        self.assertEqual(len(embedded["matrix"]), 6)

        # Refuses overwrite without --overwrite, succeeds with --overwrite.
        code_refuse, _, err_refuse = self.run_cli(
            "--days", "30", "--scenario", "solo", "--no-sensitivity", "--markdown", str(md_path),
        )
        self.assertEqual(code_refuse, 2)
        self.assertIn("error:", err_refuse)

        code_ow, _, err_ow = self.run_cli(
            "--days", "30", "--scenario", "solo", "--no-sensitivity",
            "--markdown", str(md_path), "--overwrite",
        )
        self.assertEqual(code_ow, 0, err_ow)

    def test_one_day_run_uses_dynamic_day_counts_and_no_false_eliminated_claim(self):
        """A 1-day run where all candidates fail gates must not claim inflation eliminated or 365 days."""
        study = er.run_study(days=1, seed=42, scenario="solo", include_sensitivity=False)
        self.assertEqual(study["study"], "M3 1-Day Economy Resident-Store Cap & Sink Sensitivity Study")
        rec = study["recommendation"]
        self.assertFalse(rec["passes_all_gates"])
        self.assertIn("No candidate passes all gates over 1 day", rec["rationale"])
        self.assertNotIn("eliminates", rec["rationale"])
        self.assertNotIn("365", rec["rationale"])

        md_text = er.render_markdown(study)
        self.assertIn("## Candidate Policy Matrix (Day 1)", md_text)
        self.assertIn("## Sink Breakdown (1-Day Cumulative Raw Units Destroyed)", md_text)
        self.assertIn("1d Faucet/Sink (Res)", md_text)
        self.assertIn("**Top recommendation:** **None**", md_text)
        self.assertNotIn("365", md_text)
        self.assertNotIn("eliminates RUNAWAY_INFLATION", md_text)
        self.assertNotIn("Every capped/sunk candidate clears", md_text)


if __name__ == "__main__":
    unittest.main()
