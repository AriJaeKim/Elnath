#!/usr/bin/env python3
"""Check contacts between layer files using an external Sculta CLI.

Sculta is GPL-3.0. It stays a separate program that a developer installs. This
wrapper only runs `sculta lint` on temporary copies and never writes a model.
"""

import argparse
import json
from math import comb
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

FORMATS = {".glb", ".vrm", ".obj"}
KINDS = {"Intersecting": "INTERSECTING", "FlushContact": "CONTACT",
         "NearGap": "NEAR_GAP", "Disjoint": "DISJOINT"}
TIMEOUT_SECONDS = 120
MODEL_SUFFIXES = FORMATS | {".gltf"}
# Sculta can write models. No spelling of those options reaches it from here.
WRITE_FLAGS = {"-o", "--out", "--output", "--write", "--export", "--save", "--fix",
               "--in-place", "--overwrite", "--render", "--draw"}
INSTALL_HINT = ("Point --sculta-bin or SCULTA_BIN at an existing Sculta executable. "
                "Sculta is an external GPL-3.0 tool. Install it from "
                "https://github.com/wrong-nebula/sculta/releases and never add it to this repository.")


def _write_line(stream, text):
    encoding = getattr(stream, "encoding", None) or "utf-8"
    safe = text.encode(encoding, errors="backslashreplace").decode(encoding)
    stream.write(safe + "\n")


def _non_cwd_path_entries(cwd):
    entries = []
    for raw in os.environ.get("PATH", "").split(os.pathsep):
        cleaned = raw.strip().strip('"')
        if not cleaned or cleaned == os.curdir:
            continue
        try:
            if Path(cleaned).resolve() == cwd:
                continue
        except OSError:
            continue
        entries.append(cleaned)
    return entries


def _resolve_binary(spec):
    if not spec:
        return None
    if os.path.split(spec)[0]:
        found = shutil.which(spec)
        return Path(found).absolute() if found else None
    cwd = Path.cwd().resolve()
    entries = _non_cwd_path_entries(cwd)
    search_path = os.pathsep.join(entries)
    found = shutil.which(spec, path=search_path)
    if found and Path(found).absolute().parent.resolve() == cwd:
        found = None
        for entry in entries:
            candidate = shutil.which(os.path.join(entry, spec))
            if candidate and Path(candidate).absolute().parent.resolve() != cwd:
                found = candidate
                break
    return Path(found).absolute() if found else None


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
        try:
            result = subprocess.run(
                [str(binary), "lint", "--json", "--report-disjoint",
                 "--no-strict", "--fs-root", folder, "-"],
                cwd=folder, input="\n".join(script) + "\n", capture_output=True,
                encoding="utf-8", errors="replace", timeout=TIMEOUT_SECONDS,
            )
        except subprocess.TimeoutExpired as exc:
            raise ValueError(f"sculta lint timed out after {TIMEOUT_SECONDS}s") from exc
    if result.returncode:
        detail = (result.stderr or result.stdout or "").strip()
        suffix = f": {detail}" if detail else ""
        raise ValueError(f"sculta lint exited {result.returncode}{suffix}")
    return json.loads(result.stdout)


def summarize(graph, parts, args):
    if not isinstance(graph, dict) or not isinstance(graph.get("contacts"), list):
        raise ValueError("Invalid Sculta contact graph")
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
        raw_kind = edge["kind"]
        kind = KINDS.get(raw_kind, raw_kind)
        if kind not in counts:
            raise ValueError(f"Unknown contact kind {raw_kind}")
        counts[kind] += 1
        if kind in blocking:
            pairs.append(dict(a=str(parts[a]), b=str(parts[b]), kind=kind, blocking=blocking[kind]))
    expected = comb(len(parts), 2)
    if len(seen) != expected:
        raise ValueError(f"Incomplete Sculta contact graph: checked {len(seen)} of {expected} pairs")
    status = "blocked" if any(p["blocking"] for p in pairs) else "warning" if pairs else "clean"
    return dict(status=status, counts=counts, pairs=pairs, checked_pairs=len(seen),
                expected_pairs=expected)


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("paths", nargs="*", type=Path, help="Layer files or flat directories")
    parser.add_argument("--sculta-bin", default=os.getenv("SCULTA_BIN") or "sculta")
    parser.add_argument("--json-out", type=Path, help="New report file (never overwritten)")
    parser.add_argument("--fail-on-intersect", action=argparse.BooleanOptionalAction, default=True)
    parser.add_argument("--fail-on-near-gap", action="store_true")
    parser.add_argument("--strict", action="store_true",
                        help="Require a complete scan of at least two distinct layers")
    parser.add_argument("--expected-pairs", type=int,
                        help="Require this many distinct pairs even if directory contents change (implies --strict)")
    parser.add_argument("--check-installed", action="store_true",
                        help="Exit 0 without Sculta: report whether it is installed, and lint any paths if it is")
    refused = sorted({arg.partition("=")[0] for arg in argv} & WRITE_FLAGS)
    if refused:
        parser.error(f"{', '.join(refused)} refused. This check is read-only and never writes or exports models.")
    args = parser.parse_args(argv)
    if args.expected_pairs is not None:
        if args.expected_pairs < 1:
            parser.error("--expected-pairs must be positive")
        args.strict = True
    if args.strict and args.check_installed:
        parser.error("--strict requires a scan and cannot be combined with --check-installed")
    if not args.paths and not args.check_installed:
        parser.error("the following arguments are required: paths")
    if args.json_out and args.json_out.suffix.lower() in MODEL_SUFFIXES:
        parser.error("--json-out must not name a model. This check is read-only.")
    binary = _resolve_binary(args.sculta_bin)
    if args.check_installed and not binary:
        report = dict(status="skipped", reason=f"Sculta is not installed. {INSTALL_HINT}")
    elif not args.paths:
        report = dict(status="installed", reason=f"Sculta found at {binary}")
    elif not binary:
        report = dict(status="missing_binary", error=INSTALL_HINT)
    else:
        try:
            parts = layers(args.paths)
            if args.strict and len(parts) < 2:
                raise ValueError("Strict lint requires at least two distinct layers")
            expected = comb(len(parts), 2)
            if args.expected_pairs is not None and expected != args.expected_pairs:
                raise ValueError(f"Expected {args.expected_pairs} pairs, found {expected} from {len(parts)} layers")
            report = summarize(lint(binary, parts), parts, args)
        except (OSError, ValueError, KeyError, TypeError) as exc:
            report = dict(status="error", error=f"Layer lint failed: {exc}")
    if args.json_out:
        try:
            with args.json_out.open("x", encoding="utf-8") as output:
                json.dump(report, output, indent=2, ensure_ascii=False)
        except OSError as exc:
            _write_line(sys.stderr, str(exc))
            return 2
    if "error" in report:
        _write_line(sys.stderr, report["error"])
    elif "reason" in report:
        _write_line(sys.stdout, f"{report['status'].upper()}: {report['reason']}")
    else:
        if args.strict:
            _write_line(sys.stdout, f"Checked {report['checked_pairs']} of {report['expected_pairs']} pairs")
        _write_line(sys.stdout, " ".join(f"{k}={v}" for k, v in report["counts"].items()))
        if not sum(report["counts"].values()):
            _write_line(sys.stdout, "One layer supplied. No pairs checked.")
        for pair in report["pairs"]:
            level = "BLOCK" if pair["blocking"] else "WARN"
            _write_line(sys.stdout, f"{level} {pair['kind']}: {pair['a']} / {pair['b']}")
    return 2 if "error" in report else int(report["status"] == "blocked")


if __name__ == "__main__":
    sys.exit(main())
