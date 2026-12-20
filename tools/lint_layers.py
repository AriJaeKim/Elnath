#!/usr/bin/env python3
"""Check contacts between layer files using an external Sculta CLI."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

FORMATS = {".glb", ".vrm", ".obj"}
KINDS = {"Intersecting": "INTERSECTING", "FlushContact": "CONTACT",
         "NearGap": "NEAR_GAP", "Disjoint": "DISJOINT"}


def layers(paths):
    files = {}
    for path in paths:
        candidates = sorted(path.iterdir()) if path.is_dir() else [path]
        matches = [p for p in candidates if p.is_file() and p.suffix.lower() in FORMATS]
        if not matches:
            raise ValueError(f"No .glb, .vrm or .obj layers found at {path}")
        for file in matches:
            files.setdefault(file.resolve(), file)
    return {f"layer{i}": file for i, file in enumerate(files.values())}


def lint(binary, parts):
    # Only generated names enter the script. VRM is a GLB container.
    with TemporaryDirectory() as folder:
        script = []
        for name, path in parts.items():
            filename = name + (".obj" if path.suffix.lower() == ".obj" else ".glb")
            shutil.copyfile(path, Path(folder) / filename)
            script.append(f'{name} = load("{filename}")')
        result = subprocess.run(
            [str(Path(binary).resolve()), "lint", "--json", "--report-disjoint",
             "--no-strict", "--fs-root", folder, "-"],
            cwd=folder, input="\n".join(script) + "\n", capture_output=True, encoding="utf-8",
        )
    if result.returncode:
        raise ValueError(f"sculta lint exited {result.returncode}: {result.stderr.strip()}")
    return json.loads(result.stdout)


def summarize(graph, parts, args):
    counts = dict.fromkeys(KINDS.values(), 0)
    pairs = []
    seen = set()
    blocking = {"INTERSECTING": args.fail_on_intersect, "NEAR_GAP": args.fail_on_near_gap}
    for edge in graph["contacts"]:
        a, b = edge["a"], edge["b"]
        pair = frozenset((a, b))
        if a not in parts or b not in parts or a == b or pair in seen:
            raise ValueError(f"Invalid or duplicate pair {a}, {b}")
        seen.add(pair)
        kind = KINDS.get(edge["kind"], edge["kind"])
        counts[kind] += 1
        if kind in blocking:
            pairs.append(dict(a=str(parts[a]), b=str(parts[b]), kind=kind, blocking=blocking[kind]))
    if len(seen) != len(parts) * (len(parts) - 1) // 2:
        raise ValueError("Incomplete Sculta contact graph")
    status = "blocked" if any(p["blocking"] for p in pairs) else "warning" if pairs else "clean"
    return dict(status=status, counts=counts, pairs=pairs)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("paths", nargs="+", type=Path, help="Layer files or flat directories")
    parser.add_argument("--sculta-bin", default=os.getenv("SCULTA_BIN") or "sculta")
    parser.add_argument("--json-out", type=Path, help="New report file (never overwritten)")
    parser.add_argument("--fail-on-intersect", action=argparse.BooleanOptionalAction, default=True)
    parser.add_argument("--fail-on-near-gap", action="store_true")
    args = parser.parse_args(argv)
    binary = shutil.which(args.sculta_bin)
    if not binary:
        report = dict(status="missing_binary", error="Point --sculta-bin or SCULTA_BIN at an existing Sculta executable.")
    else:
        try:
            parts = layers(args.paths)
            report = summarize(lint(binary, parts), parts, args)
        except (OSError, ValueError, KeyError, TypeError) as exc:
            report = dict(status="error", error=f"Layer lint failed: {exc}")
    if "error" in report:
        print(report["error"], file=sys.stderr)
    else:
        print(" ".join(f"{k}={v}" for k, v in report["counts"].items()))
        if not sum(report["counts"].values()):
            print("One layer supplied. No pairs checked.")
        for pair in report["pairs"]:
            level = "BLOCK" if pair["blocking"] else "WARN"
            print(f"{level} {pair['kind']}: {pair['a']} / {pair['b']}")
    if args.json_out:
        try:
            with args.json_out.open("x", encoding="utf-8") as output:
                json.dump(report, output, indent=2)
        except OSError as exc:
            print(exc, file=sys.stderr)
            return 2
    return 2 if "error" in report else int(report["status"] == "blocked")


if __name__ == "__main__":
    sys.exit(main())
