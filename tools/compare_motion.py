"""Compare paired --motion-qa runs with and without regional contact."""
from __future__ import annotations

import argparse
import json
import math
import os
from pathlib import Path
import stat as stat_mod
import sys
from typing import Any

FIRST_TICK = 121
SAMPLE_COUNT = 1200
LAST_TICK_EXCLUSIVE = FIRST_TICK + SAMPLE_COUNT
CONTACT_PAIRS = 6
MAX_U32 = 2**32 - 1
PROBE_START_TICK = 660
PROBE_END_TICK_EXCLUSIVE = 780
INDENT_CHECK_TICKS = (680, 720, 760)
MIN_INDENT_MM = 7.0
MAX_OPPOSITE_MM = 2.0
MAX_REPORT_BYTES = 128 * 1024 * 1024  # 128 MiB cap for untrusted JSON input.


def require(condition: bool, message: str) -> None:
    if not condition:
        raise ValueError(message)


def _reject_json_constant(token: str) -> Any:
    raise ValueError(f"non-standard JSON numeric constant {token!r}")


def _reject_duplicate_keys(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    obj: dict[str, Any] = {}
    for key, value in pairs:
        if key in obj:
            raise ValueError(f"duplicate JSON object key {key!r}")
        obj[key] = value
    return obj


def finite_number(value: Any, message: str) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise ValueError(message)
    try:
        num = float(value)
    except OverflowError as exc:
        raise ValueError(message) from exc
    if not math.isfinite(num):
        raise ValueError(message)
    return num


def finite_nonneg(value: Any, message: str) -> float:
    num = finite_number(value, message)
    if num < 0.0:
        raise ValueError(message)
    return num


def nonempty_str(value: Any, message: str) -> str:
    if not isinstance(value, str) or not value.strip():
        raise ValueError(message)
    return value


def finite_vec3(value: Any, message: str) -> tuple[float, float, float]:
    if not isinstance(value, (list, tuple)) or len(value) < 3:
        raise ValueError(message)
    return (
        finite_number(value[0], message),
        finite_number(value[1], message),
        finite_number(value[2], message),
    )


def load_report(folder: Path) -> dict[str, Any]:
    path = folder / "motion_report.json"
    if folder.is_symlink() or path.is_symlink():
        raise ValueError(f"refusing to follow symlink: {path}")
    with path.open("rb") as fh:
        st = os.fstat(fh.fileno())
        if not stat_mod.S_ISREG(st.st_mode):
            raise ValueError(f"report is not a regular file: {path}")
        if st.st_size > MAX_REPORT_BYTES:
            raise ValueError(f"report exceeds {MAX_REPORT_BYTES} byte limit: {path}")
        raw_bytes = fh.read(MAX_REPORT_BYTES + 1)
    if len(raw_bytes) > MAX_REPORT_BYTES:
        raise ValueError(f"report exceeds {MAX_REPORT_BYTES} byte limit: {path}")
    try:
        data = json.loads(
            raw_bytes.decode("utf-8"),
            parse_constant=_reject_json_constant,
            object_pairs_hook=_reject_duplicate_keys,
        )
    except RecursionError as exc:
        raise ValueError(f"malformed JSON in {path}: {exc}") from exc
    if not isinstance(data, dict):
        raise ValueError(f"expected top-level JSON object in {path}")
    return data


def check_contacts(regional: dict[str, Any], enabled: bool) -> None:
    require(isinstance(regional, dict), "expected regional object")
    # Metrics::record adds six u32 projection counts once per sampled tick.
    totals = [0] * CONTACT_PAIRS
    traces = regional["traces"]
    require(isinstance(traces, dict) and len(traces) == SAMPLE_COUNT, "incomplete contact traces")
    for tick in range(FIRST_TICK, LAST_TICK_EXCLUSIVE):
        trace = traces.get(str(tick))
        contacts = trace.get("contacts") if isinstance(trace, dict) else None
        hits = contacts.get("hits") if isinstance(contacts, dict) else None
        require(
            isinstance(hits, list)
            and len(hits) == len(totals)
            and all(type(n) is int and 0 <= n <= MAX_U32 for n in hits),
            f"invalid contact counts at {tick}",
        )
        for i, count in enumerate(hits):
            totals[i] += count
    reported = regional.get("pair_hits")
    require(
        isinstance(reported, list)
        and all(type(n) is int for n in reported)
        and reported == totals,
        "contact totals mismatch",
    )
    if enabled:
        require(all(totals), "missing contact pair")
    else:
        require(
            all(count == 0 for count in totals),
            "unexpected contact hits when regional contacts disabled",
        )


def compare(on: dict[str, Any], off: dict[str, Any]) -> dict[int, dict[str, float]]:
    require(isinstance(on, dict) and isinstance(off, dict), "expected report objects")
    for run, enabled in ((on, True), (off, False)):
        require(
            run["failure"] is None
            and run["secondary"] == "xpbd"
            and run["regional_contacts"] is enabled,
            "wrong capture mode or failure",
        )
        require(
            isinstance(run["samples"], list)
            and len(run["samples"]) == SAMPLE_COUNT
            and type(run["skipped_ticks"]) is int
            and run["skipped_ticks"] == 0,
            "incomplete capture",
        )
    for key in ("build_sha", "build_dirty", "avatar_sha256", "render_hz", "seed", "atlas_digest"):
        require(on[key] == off[key], f"{key} mismatch")
    for key in ("build_sha", "avatar_sha256", "atlas_digest"):
        nonempty_str(on[key], f"{key} mismatch")
    on_reg = on.get("regional")
    off_reg = off.get("regional")
    require(
        isinstance(on_reg, dict) and isinstance(off_reg, dict),
        "missing or invalid regional section",
    )
    table_digest = nonempty_str(on_reg.get("table_sha256"), "sidecar mismatch")
    require(table_digest == off_reg.get("table_sha256"), "sidecar mismatch")
    digest = nonempty_str(on_reg.get("manifest_sha256"), "manifest mismatch")
    require(digest == off_reg.get("manifest_sha256"), "manifest mismatch")
    for i, (a, b) in enumerate(zip(on["samples"], off["samples"], strict=True)):
        require(
            isinstance(a, dict)
            and isinstance(b, dict)
            and type(a["tick"]) is int
            and type(b["tick"]) is int
            and a["tick"] == b["tick"] == i + FIRST_TICK
            and isinstance(a["replay_digest"], str)
            and bool(a["replay_digest"])
            and a["replay_digest"] == b["replay_digest"],
            f"replay mismatch at {i}",
        )
    check_contacts(on_reg, True)
    check_contacts(off_reg, False)
    finite_nonneg(on_reg.get("minimum_body_gpu_gap_mm"), "unresolved surface contact")
    require(
        type(on_reg.get("unverified_sweeps")) is int
        and on_reg["unverified_sweeps"] == 0,
        "unresolved surface contact",
    )
    require((on_reg["cloth"] is None) == (off_reg["cloth"] is None), "cloth mismatch")
    result: dict[int, dict[str, float]] = {}
    for tick in range(FIRST_TICK, LAST_TICK_EXCLUSIVE):
        a, b = (r["traces"][str(tick)] for r in (on_reg, off_reg))
        require(isinstance(a, dict) and isinstance(b, dict), f"invalid trace at {tick}")
        require(
            a["anchors"] == b["anchors"]
            and a["rotations"] == b["rotations"]
            and a["flex_mm"] == b["flex_mm"],
            f"pose mismatch at {tick}",
        )
        if on_reg["cloth"] is not None:
            a_gap = finite_nonneg(
                a.get("cloth_body_gap_mm"),
                f"cloth penetration or missing measurement at {tick}",
            )
            b_gap = finite_nonneg(
                b.get("cloth_body_gap_mm"),
                f"cloth penetration or missing measurement at {tick}",
            )
            require(a_gap == b_gap, f"cloth pose mismatch at {tick}")
        if PROBE_START_TICK <= tick < PROBE_END_TICK_EXCLUSIVE:
            finite_nonneg(a.get("gpu_gap_mm"), f"controlled probe penetration at {tick}")
        if tick in INDENT_CHECK_TICKS:
            a_inward = finite_number(a.get("gpu_inward_mm"), f"indentation or opposite patch at {tick}")
            b_inward = finite_number(b.get("gpu_inward_mm"), f"indentation or opposite patch at {tick}")
            depth = a_inward - b_inward
            a_gpu = a.get("gpu")
            b_gpu = b.get("gpu")
            require(
                isinstance(a_gpu, list)
                and len(a_gpu) >= 2
                and isinstance(b_gpu, list)
                and len(b_gpu) >= 2,
                f"indentation or opposite patch at {tick}",
            )
            pt_a = finite_vec3(a_gpu[1], f"indentation or opposite patch at {tick}")
            pt_b = finite_vec3(b_gpu[1], f"indentation or opposite patch at {tick}")
            opposite = 1000.0 * math.dist(pt_a, pt_b)
            require(
                math.isfinite(depth)
                and math.isfinite(opposite)
                and depth >= MIN_INDENT_MM
                and opposite < MAX_OPPOSITE_MM,
                f"indentation or opposite patch at {tick}",
            )
            result[tick] = dict(indent_mm=depth, opposite_mm=opposite)
    for reg in (on_reg, off_reg):
        cloth = reg["cloth"]
        if cloth is not None:
            require(isinstance(cloth, dict), "invalid minimum cloth clearance")
            minimum = finite_nonneg(
                cloth.get("min_cloth_body_gap_mm"), "invalid minimum cloth clearance"
            )
            min_trace_gap = min(
                float(t["cloth_body_gap_mm"]) for t in reg["traces"].values()
            )
            require(minimum <= min_trace_gap, "invalid minimum cloth clearance")
    require(on_reg["cloth"] == off_reg["cloth"], "cloth mismatch")
    return result


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("on", type=Path)
    parser.add_argument("off", type=Path)
    args = parser.parse_args(argv)
    try:
        on_report = load_report(args.on)
        off_report = load_report(args.off)
        summary = compare(on_report, off_report)
    except (
        OSError,
        ValueError,
        KeyError,
        TypeError,
        UnicodeDecodeError,
        json.JSONDecodeError,
        RecursionError,
    ) as exc:
        print(f"Error: {exc}", file=sys.stderr)
        return 2
    print(json.dumps(summary, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
