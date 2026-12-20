"""Audit cumulative item counts from empty packs at days 30, 90 and 365."""
import argparse
import json
from pathlib import Path
import sys

SAMPLE = Path(__file__).with_name("economy_ledger.json")
HORIZONS = (30, 90, 365)
FLOWS = ("gathered", "crafted", "inputs", "commissions", "gifts", "boosts")
FIELDS = {"days", "inventory", *FLOWS}
# Fixture guardrail for stock growth, not a price index or a balance target.
MAX_SURPLUS_PERCENT = 15


def unique_fields(pairs):
    row = dict(pairs)
    if len(row) != len(pairs):
        raise ValueError("duplicate ledger field")
    return row


def audit(rows):
    if not isinstance(rows, list) or len(rows) != len(HORIZONS):
        raise ValueError("expected one snapshot each for days 30, 90 and 365")
    previous = dict.fromkeys(FIELDS, 0)
    report = []
    for days, row in zip(HORIZONS, rows):
        if not isinstance(row, dict) or row.keys() != FIELDS:
            raise ValueError(f"day {days} has missing or unknown fields")
        for name, value in row.items():
            if type(value) is not int or not 0 <= value < 2**64:
                raise ValueError(f"day {days} needs a nonnegative u64 count for {name}")
        if row["days"] != days:
            raise ValueError(f"expected day {days} in chronological order")
        if any(row[key] < previous[key] for key in FLOWS):
            raise ValueError(f"day {days} has decreasing cumulative flows")

        faucets = row["gathered"] + row["crafted"]
        sinks = row["inputs"] + row["commissions"] + row["gifts"] + row["boosts"]
        net = faucets - sinks
        if net != row["inventory"]:
            raise ValueError(f"day {days} conservation failed, expected {net} items, found {row['inventory']}")
        if 100 * net > MAX_SURPLUS_PERCENT * sinks:
            raise ValueError(f"day {days} inflation alert, surplus exceeds {MAX_SURPLUS_PERCENT}% of sinks")
        report.append({
            "days": days,
            "faucets": faucets,
            "sinks": sinks,
            "ratio": faucets / sinks if sinks else None,
            "net_per_day": net / days,
        })
        previous = row
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ledger", nargs="?", type=Path, default=SAMPLE,
                        help="JSON array of cumulative snapshots (default: Rust test fixture)")
    args = parser.parse_args()
    try:
        rows = json.loads(args.ledger.read_text(encoding="utf-8"), object_pairs_hook=unique_fields)
        print(json.dumps(audit(rows), indent=2))
    except (OSError, ValueError, RecursionError) as error:
        print(f"economy audit failed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
