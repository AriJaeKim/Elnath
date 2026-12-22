"""Exercise the isolated CLI and its Rust-verified cumulative ledger."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

TOOLS = Path(__file__).resolve().parent


class EconomyAudit(unittest.TestCase):
    def setUp(self):
        self.rows = json.loads((TOOLS / "economy_ledger.json").read_text(encoding="utf-8"))

    def cli(self, *args):
        return subprocess.run(
            [sys.executable, "-I", "-B", TOOLS / "economy_audit.py", *args],
            capture_output=True, text=True, check=False,
        )

    def check_input(self, rows, error=None):
        with tempfile.TemporaryDirectory() as directory:
            ledger = Path(directory) / "ledger.json"
            ledger.write_text(json.dumps(rows), encoding="utf-8")
            result = self.cli(ledger)
        if error is None:
            self.assertEqual(result.returncode, 0, result.stderr)
            return json.loads(result.stdout)
        self.assertEqual(result.returncode, 1)
        self.assertIn(error, result.stderr)
        self.assertEqual(result.stdout, "")

    def test_horizon_ratios_and_net_rates(self):
        result = self.cli()
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads(result.stdout)
        self.assertEqual([row["days"] for row in report], [30, 90, 365])
        for row, (sources, sinks) in zip(report, [(298, 270), (754, 726), (2884, 2856)]):
            self.assertEqual((row["faucets"], row["sinks"]), (sources, sinks))
            self.assertAlmostEqual(row["ratio"], sources / sinks)
            self.assertAlmostEqual(row["net_per_day"], 28 / row["days"])

    def test_conserved_external_ledger_can_draw_down_inventory(self):
        self.rows[-1]["gifts"] += 28
        self.rows[-1]["inventory"] = 0
        self.assertEqual(self.check_input(self.rows)[-1]["ratio"], 1)

    def test_phantom_item(self):
        self.rows[1]["inventory"] += 1
        self.check_input(self.rows, "conservation failed")

    def test_negative_and_non_integer_flows(self):
        for count in (-1, True, 0.5):
            with self.subTest(count=count):
                self.rows[0]["inputs"] = count
                self.check_input(self.rows, "nonnegative")

    def test_conserved_runaway_stock(self):
        self.rows[-1]["gathered"] += 500
        self.rows[-1]["inventory"] += 500
        self.check_input(self.rows, "inflation alert")

    def test_no_activity_has_no_ratio(self):
        for row in self.rows:
            row.update({key: 0 for key in row if key != "days"})
        self.assertIsNone(self.check_input(self.rows)[0]["ratio"])
        self.rows[0].update(gathered=1, inventory=1)
        self.check_input(self.rows, "inflation alert")

    def test_missing_duplicate_and_decreasing_snapshots(self):
        self.check_input(self.rows[:-1], "one snapshot")
        self.check_input([self.rows[0], self.rows[0], self.rows[2]], "chronological")
        self.rows[1]["commission_count"] = 90
        self.check_input(self.rows, "unknown fields")
        del self.rows[1]["commission_count"]
        self.rows[1]["gifts"] = 39
        self.check_input(self.rows, "decreasing")


if __name__ == "__main__":
    unittest.main()
