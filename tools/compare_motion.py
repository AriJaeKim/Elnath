"""Compare paired --motion-qa runs with and without regional contact."""
import argparse
import json
import math
from pathlib import Path


def require(condition, message):
    if not condition:
        raise ValueError(message)


def check_contacts(regional, enabled):
    # Metrics::record adds six u32 projection counts once per sampled tick.
    totals = [0] * 6
    traces = regional["traces"]
    require(len(traces) == 1200, "incomplete contact traces")
    for tick in range(121, 1321):
        trace = traces.get(str(tick))
        contacts = trace.get("contacts") if isinstance(trace, dict) else None
        hits = contacts.get("hits") if isinstance(contacts, dict) else None
        require(isinstance(hits, list) and len(hits) == len(totals)
                and all(type(n) is int and 0 <= n < 2**32 for n in hits),
                f"invalid contact counts at {tick}")
        for i, count in enumerate(hits):
            totals[i] += count
    reported = regional.get("pair_hits")
    require(isinstance(reported, list) and all(type(n) is int for n in reported)
            and reported == totals, "contact totals mismatch")
    if enabled:
        require(all(totals), "missing contact pair")


def compare(on, off):
    for run, enabled in ((on, True), (off, False)):
        require(run["failure"] is None and run["secondary"] == "xpbd"
                and run["regional_contacts"] is enabled, "wrong capture mode or failure")
        require(len(run["samples"]) == 1200 and run["skipped_ticks"] == 0, "incomplete capture")
    for key in ("build_sha", "build_dirty", "avatar_sha256", "render_hz", "seed", "atlas_digest"):
        require(on[key] == off[key], f"{key} mismatch")
    require(on["regional"]["table_sha256"] == off["regional"]["table_sha256"], "sidecar mismatch")
    digest = on["regional"].get("manifest_sha256")
    require(digest and digest == off["regional"].get("manifest_sha256"), "manifest mismatch")
    for i, (a, b) in enumerate(zip(on["samples"], off["samples"], strict=True)):
        require(a["tick"] == b["tick"] == i+121 and a["replay_digest"] == b["replay_digest"],
                f"replay mismatch at {i}")
    check_contacts(on["regional"], True)
    check_contacts(off["regional"], False)
    require(on["regional"]["minimum_body_gpu_gap_mm"] >= 0
            and on["regional"]["unverified_sweeps"] == 0, "unresolved surface contact")
    require((on["regional"]["cloth"] is None) == (off["regional"]["cloth"] is None), "cloth mismatch")
    result = {}
    for tick in range(121, 1321):
        a, b = (r["regional"]["traces"][str(tick)] for r in (on, off))
        require(a["anchors"] == b["anchors"] and a["rotations"] == b["rotations"]
                and a["flex_mm"] == b["flex_mm"], f"pose mismatch at {tick}")
        if on["regional"]["cloth"] is not None:
            for trace in (a, b):
                gap = trace.get("cloth_body_gap_mm")
                require(gap is not None and math.isfinite(gap) and gap >= 0,
                        f"cloth penetration or missing measurement at {tick}")
            require(a["cloth_body_gap_mm"] == b["cloth_body_gap_mm"], f"cloth pose mismatch at {tick}")
        if 660 <= tick < 780:
            require(a["gpu_gap_mm"] >= 0, f"controlled probe penetration at {tick}")
        if tick in (680, 720, 760):
            depth = a["gpu_inward_mm"] - b["gpu_inward_mm"]
            opposite = 1000 * math.dist(a["gpu"][1][:3], b["gpu"][1][:3])
            require(depth >= 7 and opposite < 2, f"indentation or opposite patch at {tick}")
            result[tick] = dict(indent_mm=depth, opposite_mm=opposite)
    for run in (on, off):
        cloth = run["regional"]["cloth"]
        if cloth is not None:
            minimum = cloth.get("min_cloth_body_gap_mm")
            require(minimum is not None and math.isfinite(minimum)
                    and 0 <= minimum <= min(t["cloth_body_gap_mm"] for t in run["regional"]["traces"].values()),
                    "invalid minimum cloth clearance")
    require(on["regional"]["cloth"] == off["regional"]["cloth"], "cloth mismatch")
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("on", type=Path)
    parser.add_argument("off", type=Path)
    args = parser.parse_args()
    print(json.dumps(compare(*(json.loads((folder / "motion_report.json").read_text(encoding="utf8"))
                                for folder in (args.on, args.off))), indent=2))
