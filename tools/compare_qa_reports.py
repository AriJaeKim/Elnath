#!/usr/bin/env python3
"""Offline regression diff tool for Elnath QA JSON reports.

Pure Python standard library only. Compares baseline vs candidate outputs from:
  - `--qa-suite`   (`qa_report.json`, schema_version 2)
  - `--qa-holdout` (`qa_report.json`, mode "qa-holdout")
  - `--render-qa`  (`render_report.json`, mode "render-qa")
  - `--motion-qa`  (`motion_report.json`)

Exit codes:
  0  PASS (no regressions)
  1  REGRESSION (BLAKE3 digest drift, frame-time regression, joint-continuity /
     crossed-layer / scalp-exposure regression, dropped measurements/verdicts,
     or candidate QA failure)
  2  ERROR (invalid CLI arguments, missing files, malformed JSON, schema
     mismatch, or I/O error)
"""

from __future__ import annotations

import argparse
from dataclasses import asdict, dataclass
import json
import math
import os
from pathlib import Path
import sys
from typing import Any, Callable

EXIT_PASS = 0
EXIT_REGRESSION = 1
EXIT_ERROR = 2

DEFAULT_MAX_FRAME_REGRESSION_PCT = 10.0
DEFAULT_MAX_CONTINUITY_REGRESSION_PCT = 0.0
MAX_SPRING_LENGTH_ERROR_MM = 0.5
MIN_SHOT_LUMINANCE = 1.0
MIN_CROWN_PATCH_PX = 12
MAX_CLEARANCE_REGRESSION_MM = 0.1
MAX_OPEN_SHARE_REGRESSION = 1e-4
FLOAT_EPS = 1e-6
MAX_REPORT_BYTES = 128 * 1024 * 1024  # 128 MiB cap for untrusted JSON input.

KNOWN_REPORT_FILENAMES = (
    "qa_report.json",
    "render_report.json",
    "motion_report.json",
)

CONTINUITY_CLIPS = ("session", "idle_loop", "walk_loop", "run_loop")

RENDER_METADATA_KEYS = ("optimized", "part", "adapter", "avatar_sha256")

CRITICAL_SCENE_KEYS = (
    "gaze_rigs",
    "active_animation_players",
    "face_materials",
    "hair_materials",
    "eye_materials",
)

ALL_SCENE_NUMERIC_KEYS = (
    "gaze_rigs",
    "spring_roots",
    "active_animation_players",
    "face_materials",
    "hair_materials",
    "eye_materials",
    "outline_materials",
    "visible_outlines",
    "gpu_grass_blades",
)


class ReportError(ValueError):
    """Raised when an input report is missing, malformed, or incompatible."""


@dataclass(frozen=True)
class Thresholds:
    max_frame_regression_pct: float = DEFAULT_MAX_FRAME_REGRESSION_PCT
    max_continuity_regression_pct: float = DEFAULT_MAX_CONTINUITY_REGRESSION_PCT


@dataclass(frozen=True)
class MetricDiff:
    report: str
    category: str
    metric: str
    baseline: str
    candidate: str
    delta: str
    status: str  # PASS | IMPROVED | REGRESSION | WARN | INFO
    reason: str = ""


def _reject_json_constant(token: str) -> Any:
    raise ReportError(f"Non-standard JSON numeric constant {token!r} is not allowed")


def _as_number(value: Any, context: str) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise ReportError(f"Expected finite number for {context}, got {type(value).__name__}")
    try:
        num = float(value)
    except OverflowError as exc:
        raise ReportError(f"Number overflow for {context}") from exc
    if not math.isfinite(num):
        raise ReportError(f"Expected finite number for {context}, got {value!r}")
    return num


def _as_int(value: Any, context: str) -> int:
    if not isinstance(value, int) or isinstance(value, bool):
        raise ReportError(f"Expected integer for {context}, got {type(value).__name__}")
    return value


def _as_bool(value: Any, context: str) -> bool:
    if not isinstance(value, bool):
        raise ReportError(f"Expected boolean for {context}, got {type(value).__name__}")
    return value


def _as_str(value: Any, context: str) -> str:
    if not isinstance(value, str):
        raise ReportError(f"Expected string for {context}, got {type(value).__name__}")
    return value


def _as_nonempty_str(value: Any, context: str) -> str:
    text = _as_str(value, context)
    if not text:
        raise ReportError(f"Expected non-empty string for {context}")
    return text


def _as_dict(value: Any, context: str) -> dict[str, Any]:
    if not isinstance(value, dict):
        raise ReportError(f"Expected object for {context}, got {type(value).__name__}")
    return value


def _as_list(value: Any, context: str) -> list[Any]:
    if not isinstance(value, list):
        raise ReportError(f"Expected array for {context}, got {type(value).__name__}")
    return value


def _index_dicts(
    items: list[Any],
    context: str,
    key_fn: Callable[[dict[str, Any], int], Any],
) -> dict[Any, dict[str, Any]]:
    """Validate every array element is a dict BEFORE computing its lookup key."""
    indexed: dict[Any, dict[str, Any]] = {}
    for idx, raw in enumerate(items):
        entry = _as_dict(raw, f"{context}[{idx}]")
        key = key_fn(entry, idx)
        if key in indexed:
            raise ReportError(f"Duplicate key {key!r} in {context}")
        indexed[key] = entry
    return indexed


def _record_missing(
    diffs: list[MetricDiff],
    report: str,
    category: str,
    metric: str,
    baseline: str = "present",
    candidate: str = "missing",
    reason: str = "",
) -> None:
    diffs.append(
        MetricDiff(
            report=report,
            category=category,
            metric=metric,
            baseline=baseline,
            candidate=candidate,
            delta="MISSING",
            status="REGRESSION",
            reason=reason or f"Candidate missing {metric}",
        )
    )


def load_json_report(path: Path) -> dict[str, Any]:
    """Read and validate a UTF-8 JSON report object from disk."""
    try:
        stat = path.stat()
    except OSError as exc:
        raise ReportError(f"Cannot stat report {path}: {exc}") from exc
    if not path.is_file():
        raise ReportError(f"Report path is not a regular file: {path}")
    if stat.st_size > MAX_REPORT_BYTES:
        raise ReportError(
            f"Report {path} exceeds {MAX_REPORT_BYTES} byte limit ({stat.st_size} bytes)"
        )
    try:
        raw = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        raise ReportError(f"Cannot read UTF-8 report {path}: {exc}") from exc
    try:
        data = json.loads(raw, parse_constant=_reject_json_constant)
    except (json.JSONDecodeError, RecursionError, ValueError) as exc:
        if isinstance(exc, ReportError):
            raise
        raise ReportError(f"Malformed JSON in {path}: {exc}") from exc
    if not isinstance(data, dict):
        raise ReportError(
            f"Expected top-level JSON object in {path}, got {type(data).__name__}"
        )
    return data


def detect_report_kind(data: dict[str, Any], source: str = "<memory>") -> str:
    """Detect which Elnath QA report schema a JSON object matches."""
    if "schema_version" in data:
        _as_int(data["schema_version"], f"{source}.schema_version")
    mode = data.get("mode")
    if mode is not None and not isinstance(mode, str):
        raise ReportError(f"Expected string for {source}.mode")

    if mode == "render-qa":
        if "timing" in data and data["timing"] is not None:
            _as_list(data["timing"], f"{source}.timing")
        if "failures" in data and data["failures"] is not None:
            _as_list(data["failures"], f"{source}.failures")
        return "render-qa"

    if mode == "qa-holdout":
        _as_str(data.get("replay_digest"), f"{source}.replay_digest")
        _as_dict(data.get("tune"), f"{source}.tune")
        _as_dict(data.get("holdout"), f"{source}.holdout")
        return "qa-holdout"

    if (
        (mode is None or mode == "qa-suite")
        and "shots" in data
        and "scene" in data
        and "replay_digest" in data
    ):
        _as_str(data["replay_digest"], f"{source}.replay_digest")
        _as_dict(data["scene"], f"{source}.scene")
        _as_list(data["shots"], f"{source}.shots")
        return "qa-suite"

    if "samples" in data and any(
        key in data for key in ("atlas_digest", "secondary", "joint_continuity", "angles", "failure")
    ):
        _as_list(data["samples"], f"{source}.samples")
        return "motion-qa"

    raise ReportError(
        f"Unrecognized Elnath QA report schema in {source}: expected qa-suite, "
        "qa-holdout, render-qa, or motion-qa fields"
    )


def _short_digest(digest: str | None) -> str:
    if digest is None:
        return "null"
    if len(digest) <= 16:
        return f"`{digest}`"
    return f"`{digest[:12]}...`"


def _fmt_float(value: float, unit: str = "") -> str:
    formatted = f"{value:.3f}".rstrip("0").rstrip(".")
    if formatted == "-0":
        formatted = "0"
    return f"{formatted} {unit}".strip()


def _pct_delta(base: float, cand: float) -> float:
    if abs(base) <= FLOAT_EPS:
        if abs(cand) <= FLOAT_EPS:
            return 0.0
        return math.inf if cand > 0.0 else -math.inf
    return ((cand - base) / base) * 100.0


def _fmt_pct(pct: float) -> str:
    if math.isinf(pct):
        return "+inf%" if pct > 0 else "-inf%"
    sign = "+" if pct > 0 else ""
    return f"{sign}{pct:.2f}%"


def _compare_digest(
    diffs: list[MetricDiff],
    report: str,
    metric: str,
    base_val: Any,
    cand_val: Any,
) -> None:
    base_str = _as_nonempty_str(base_val, f"baseline.{metric}") if base_val is not None else None
    cand_str = _as_nonempty_str(cand_val, f"candidate.{metric}") if cand_val is not None else None

    if base_str is None and cand_str is None:
        return
    if base_str != cand_str:
        diffs.append(
            MetricDiff(
                report=report,
                category="replay_digest",
                metric=metric,
                baseline=_short_digest(base_str),
                candidate=_short_digest(cand_str),
                delta="DRIFT",
                status="REGRESSION",
                reason=f"BLAKE3 {metric} drifted ({base_str} -> {cand_str})",
            )
        )
    else:
        diffs.append(
            MetricDiff(
                report=report,
                category="replay_digest",
                metric=metric,
                baseline=_short_digest(base_str),
                candidate=_short_digest(cand_str),
                delta="MATCH",
                status="PASS",
            )
        )


def _compare_verdict(
    diffs: list[MetricDiff],
    report: str,
    category: str,
    metric: str,
    base_val: Any,
    cand_val: Any,
) -> None:
    """Compare an optional boolean verdict; true -> null or any false is a regression."""
    b_bool = _as_bool(base_val, f"baseline.{metric}") if base_val is not None else None
    c_bool = _as_bool(cand_val, f"candidate.{metric}") if cand_val is not None else None
    if b_bool is None and c_bool is None:
        return
    if c_bool is None:
        _record_missing(
            diffs,
            report,
            category,
            metric,
            baseline=str(b_bool).lower(),
            candidate="null",
            reason=f"{metric} became unmeasured/null in candidate (baseline {str(b_bool).lower()})",
        )
        return
    if c_bool is False:
        status = "REGRESSION"
        reason = f"{metric} failed in candidate"
    elif b_bool is False and c_bool is True:
        status = "IMPROVED"
        reason = ""
    else:
        status = "PASS"
        reason = ""
    b_txt = str(b_bool).lower() if b_bool is not None else "null"
    c_txt = str(c_bool).lower()
    diffs.append(
        MetricDiff(
            report=report,
            category=category,
            metric=metric,
            baseline=b_txt,
            candidate=c_txt,
            delta="MATCH" if b_bool == c_bool else f"{b_txt}->{c_txt}",
            status=status,
            reason=reason,
        )
    )


def _compare_lower_is_better(
    diffs: list[MetricDiff],
    report: str,
    category: str,
    metric: str,
    base: float,
    cand: float,
    max_regression_pct: float,
    unit: str = "",
) -> None:
    delta = cand - base
    pct = _pct_delta(base, cand)
    if delta > FLOAT_EPS and pct > max_regression_pct:
        status = "REGRESSION"
        reason = (
            f"{metric} regressed from {_fmt_float(base, unit)} to "
            f"{_fmt_float(cand, unit)} ({_fmt_pct(pct)}, limit +{max_regression_pct:.2f}%)"
        )
    elif delta < -FLOAT_EPS:
        status = "IMPROVED"
        reason = ""
    else:
        status = "PASS"
        reason = ""

    diffs.append(
        MetricDiff(
            report=report,
            category=category,
            metric=metric,
            baseline=_fmt_float(base, unit),
            candidate=_fmt_float(cand, unit),
            delta=_fmt_pct(pct),
            status=status,
            reason=reason,
        )
    )


def _compare_int_lower_is_better(
    diffs: list[MetricDiff],
    report: str,
    category: str,
    metric: str,
    base: int,
    cand: int,
    unit: str = "",
) -> None:
    delta = cand - base
    if delta > 0:
        status = "REGRESSION"
        reason = f"{metric} increased from {base} to {cand} (+{delta})"
    elif delta < 0:
        status = "IMPROVED"
        reason = ""
    else:
        status = "PASS"
        reason = ""
    sign = "+" if delta > 0 else ""
    diffs.append(
        MetricDiff(
            report=report,
            category=category,
            metric=metric,
            baseline=f"{base} {unit}".strip(),
            candidate=f"{cand} {unit}".strip(),
            delta=f"{sign}{delta}",
            status=status,
            reason=reason,
        )
    )


def _compare_scalp_entry(
    diffs: list[MetricDiff],
    report: str,
    label: str,
    b_scalp: Any,
    c_scalp: Any,
    b_errors: list[str],
    c_errors: list[str],
    b_crown_patch: int | None = None,
    c_crown_patch: int | None = None,
) -> None:
    b_exposed_err = "exposed scalp" in b_errors
    c_exposed_err = "exposed scalp" in c_errors

    if b_scalp is not None or c_scalp is not None:
        if c_scalp is None:
            _record_missing(
                diffs,
                report,
                "scalp_exposure",
                f"{label} scalp",
                baseline="present",
                candidate="null",
                reason=f"{label} scalp measurement missing in candidate",
            )
            return
        if b_scalp is None:
            c_dict = _as_dict(c_scalp, f"candidate.{label}.scalp")
            c_pass = _as_bool(c_dict.get("passed"), f"candidate.{label}.scalp.passed")
            diffs.append(
                MetricDiff(
                    report=report,
                    category="scalp_exposure",
                    metric=f"{label} scalp",
                    baseline="null",
                    candidate="pass" if c_pass else "fail",
                    delta="ADDED",
                    status="REGRESSION" if not c_pass or c_exposed_err else "INFO",
                    reason=f"{label}: scalp exposure check failed" if (not c_pass or c_exposed_err) else "",
                )
            )
            return

        b_dict = _as_dict(b_scalp, f"baseline.{label}.scalp")
        c_dict = _as_dict(c_scalp, f"candidate.{label}.scalp")
        b_exp = _as_int(b_dict.get("exposed_vertices"), f"baseline.{label}.scalp.exposed_vertices")
        c_exp = _as_int(c_dict.get("exposed_vertices"), f"candidate.{label}.scalp.exposed_vertices")
        b_ratio = _as_number(b_dict.get("ratio"), f"baseline.{label}.scalp.ratio")
        c_ratio = _as_number(c_dict.get("ratio"), f"candidate.{label}.scalp.ratio")
        b_pass = _as_bool(b_dict.get("passed"), f"baseline.{label}.scalp.passed")
        c_pass = _as_bool(c_dict.get("passed"), f"candidate.{label}.scalp.passed")

        ratio_delta = c_ratio - b_ratio
        exp_delta = c_exp - b_exp

        if not c_pass or c_exposed_err or exp_delta > 0 or ratio_delta < -FLOAT_EPS:
            status = "REGRESSION"
            reasons = []
            if not c_pass or c_exposed_err:
                reasons.append("scalp exposure check failed")
            if exp_delta > 0:
                reasons.append(f"exposed_vertices {b_exp} -> {c_exp}")
            if ratio_delta < -FLOAT_EPS:
                reasons.append(f"coverage ratio {b_ratio:.4f} -> {c_ratio:.4f}")
            reason = f"{label}: " + "; ".join(reasons)
        elif (not b_pass and c_pass) or exp_delta < 0 or ratio_delta > FLOAT_EPS:
            status = "IMPROVED"
            reason = ""
        else:
            status = "PASS"
            reason = ""

        sign = "+" if exp_delta > 0 else ""
        diffs.append(
            MetricDiff(
                report=report,
                category="scalp_exposure",
                metric=f"{label} scalp",
                baseline=f"{b_exp} exp ({b_ratio * 100.0:.2f}%)",
                candidate=f"{c_exp} exp ({c_ratio * 100.0:.2f}%)",
                delta=f"{sign}{exp_delta} exp, {ratio_delta * 100.0:+.2f}pp",
                status=status,
                reason=reason,
            )
        )
        return

    # Colour-based crown check (e.g. Aster in qa-holdout when posed scalp is null).
    if b_crown_patch is not None and c_crown_patch is None:
        _record_missing(
            diffs,
            report,
            "scalp_exposure",
            f"{label} crown_patch_px",
            baseline=f"{b_crown_patch} px",
            candidate="missing",
            reason=f"{label}: candidate missing crown_patch_px",
        )
        return
    if b_crown_patch is not None and c_crown_patch is not None:
        delta = c_crown_patch - b_crown_patch
        if c_exposed_err or (delta > 0 and c_crown_patch >= MIN_CROWN_PATCH_PX):
            status = "REGRESSION"
            reason = f"{label}: crown_patch_px {b_crown_patch} -> {c_crown_patch}"
            if c_exposed_err:
                reason += " (exposed scalp)"
        elif (b_exposed_err and not c_exposed_err) or delta < 0:
            status = "IMPROVED"
            reason = ""
        else:
            status = "PASS"
            reason = ""
        sign = "+" if delta > 0 else ""
        diffs.append(
            MetricDiff(
                report=report,
                category="scalp_exposure",
                metric=f"{label} crown_patch_px",
                baseline=f"{b_crown_patch} px",
                candidate=f"{c_crown_patch} px",
                delta=f"{sign}{delta} px",
                status=status,
                reason=reason,
            )
        )
    elif c_exposed_err and not b_exposed_err:
        diffs.append(
            MetricDiff(
                report=report,
                category="scalp_exposure",
                metric=f"{label} scalp",
                baseline="ok",
                candidate="exposed scalp",
                delta="FAIL",
                status="REGRESSION",
                reason=f"{label}: exposed scalp error introduced",
            )
        )
    elif b_exposed_err and not c_exposed_err:
        diffs.append(
            MetricDiff(
                report=report,
                category="scalp_exposure",
                metric=f"{label} scalp",
                baseline="exposed scalp",
                candidate="ok",
                delta="FIXED",
                status="IMPROVED",
            )
        )


def compare_qa_suite(
    base: dict[str, Any],
    cand: dict[str, Any],
    thresholds: Thresholds,
) -> list[MetricDiff]:
    """Compare `--qa-suite` (`qa_report.json` schema 2) reports."""
    del thresholds
    report = "qa-suite"
    diffs: list[MetricDiff] = []

    _compare_digest(diffs, report, "replay_digest", base.get("replay_digest"), cand.get("replay_digest"))

    for key in ("seed", "tick"):
        if key in base or key in cand:
            if key in base and cand.get(key) is None:
                _record_missing(diffs, report, "replay_digest", key, baseline=str(base[key]), candidate="null")
                continue
            b_val = _as_int(base.get(key), f"baseline.{key}")
            c_val = _as_int(cand.get(key), f"candidate.{key}")
            if b_val != c_val:
                diffs.append(
                    MetricDiff(
                        report=report,
                        category="replay_digest",
                        metric=key,
                        baseline=str(b_val),
                        candidate=str(c_val),
                        delta=f"{c_val - b_val:+d}",
                        status="REGRESSION",
                        reason=f"qa-suite {key} mismatch ({b_val} -> {c_val})",
                    )
                )

    b_scene = _as_dict(base["scene"], "baseline.scene")
    c_scene = _as_dict(cand["scene"], "candidate.scene")
    scene_changes = 0
    for key in ALL_SCENE_NUMERIC_KEYS:
        if key not in b_scene and key not in c_scene:
            continue
        if key in b_scene and c_scene.get(key) is None:
            scene_changes += 1
            _record_missing(
                diffs,
                report,
                "scene",
                f"scene.{key}",
                baseline=str(b_scene[key]),
                candidate="missing",
            )
            continue
        if key not in b_scene:
            continue
        b_val = _as_int(b_scene[key], f"baseline.scene.{key}")
        c_val = _as_int(c_scene[key], f"candidate.scene.{key}")
        if b_val != c_val:
            scene_changes += 1
            dropped_to_zero = key in CRITICAL_SCENE_KEYS and b_val > 0 and c_val == 0
            diffs.append(
                MetricDiff(
                    report=report,
                    category="scene",
                    metric=f"scene.{key}",
                    baseline=str(b_val),
                    candidate=str(c_val),
                    delta=f"{c_val - b_val:+d}",
                    status="REGRESSION" if dropped_to_zero else "INFO",
                    reason=f"scene.{key} dropped to 0" if dropped_to_zero else "",
                )
            )
    if scene_changes == 0:
        diffs.append(
            MetricDiff(
                report=report,
                category="scene",
                metric="scene_stats",
                baseline=str(b_scene.get("render_style", "ok")),
                candidate=str(c_scene.get("render_style", "ok")),
                delta="MATCH",
                status="PASS",
            )
        )

    b_shots = _as_list(base["shots"], "baseline.shots")
    c_shots = _as_list(cand["shots"], "candidate.shots")
    b_by_path = _index_dicts(
        b_shots, "baseline.shots", lambda s, _: _as_nonempty_str(s.get("path"), "baseline.shots[].path")
    )
    c_by_path = _index_dicts(
        c_shots, "candidate.shots", lambda s, _: _as_nonempty_str(s.get("path"), "candidate.shots[].path")
    )

    missing_shots = sorted(set(b_by_path) - set(c_by_path))
    if missing_shots:
        diffs.append(
            MetricDiff(
                report=report,
                category="quality",
                metric="shots",
                baseline=f"{len(b_shots)} shots",
                candidate=f"{len(c_shots)} shots",
                delta=f"-{len(missing_shots)} missing",
                status="REGRESSION",
                reason=f"Candidate missing qa-suite shots: {', '.join(missing_shots[:5])}",
            )
        )
    else:
        max_luma_drift = 0.0
        blank_shots: list[str] = []
        for path, b_shot in sorted(b_by_path.items()):
            c_shot = c_by_path[path]
            b_luma = _as_number(b_shot.get("mean_luminance"), f"baseline.shot[{path}].mean_luminance")
            c_luma = _as_number(c_shot.get("mean_luminance"), f"candidate.shot[{path}].mean_luminance")
            b_var = _as_number(b_shot.get("luminance_variance"), f"baseline.shot[{path}].luminance_variance")
            c_var = _as_number(c_shot.get("luminance_variance"), f"candidate.shot[{path}].luminance_variance")
            max_luma_drift = max(max_luma_drift, abs(c_luma - b_luma))
            if (b_luma > MIN_SHOT_LUMINANCE and c_luma <= MIN_SHOT_LUMINANCE) or (
                b_var > MIN_SHOT_LUMINANCE and c_var <= MIN_SHOT_LUMINANCE
            ):
                blank_shots.append(path)
        if blank_shots:
            diffs.append(
                MetricDiff(
                    report=report,
                    category="quality",
                    metric="shot_luminance",
                    baseline=f"{len(b_shots)} nonblank",
                    candidate=f"{len(blank_shots)} blank",
                    delta="BLANK",
                    status="REGRESSION",
                    reason=f"Blank or low-contrast candidate shots: {', '.join(blank_shots[:5])}",
                )
            )
        else:
            diffs.append(
                MetricDiff(
                    report=report,
                    category="quality",
                    metric="shots_luminance",
                    baseline=f"{len(b_shots)} shots",
                    candidate=f"{len(c_shots)} shots",
                    delta=f"max |dluma| {_fmt_float(max_luma_drift)}",
                    status="PASS",
                )
            )

    return diffs


def compare_qa_holdout(
    base: dict[str, Any],
    cand: dict[str, Any],
    thresholds: Thresholds,
) -> list[MetricDiff]:
    """Compare `--qa-holdout` (`qa_report.json` with mode `qa-holdout`) reports."""
    del thresholds
    report = "qa-holdout"
    diffs: list[MetricDiff] = []

    _compare_digest(diffs, report, "replay_digest", base.get("replay_digest"), cand.get("replay_digest"))

    for key in ("seed", "tick"):
        if key in base or key in cand:
            if key in base and cand.get(key) is None:
                _record_missing(diffs, report, "replay_digest", key, baseline=str(base[key]), candidate="null")
                continue
            b_val = _as_int(base.get(key), f"baseline.{key}")
            c_val = _as_int(cand.get(key), f"candidate.{key}")
            if b_val != c_val:
                diffs.append(
                    MetricDiff(
                        report=report,
                        category="replay_digest",
                        metric=key,
                        baseline=str(b_val),
                        candidate=str(c_val),
                        delta=f"{c_val - b_val:+d}",
                        status="REGRESSION",
                        reason=f"qa-holdout {key} mismatch ({b_val} -> {c_val})",
                    )
                )

    for split_name in ("tune", "holdout"):
        b_split = _as_dict(base[split_name], f"baseline.{split_name}")
        c_split = _as_dict(cand[split_name], f"candidate.{split_name}")
        _compare_verdict(
            diffs, report, "quality", f"{split_name}.passed", b_split.get("passed"), c_split.get("passed")
        )

        b_shots = _index_dicts(
            _as_list(b_split.get("shots", []), f"baseline.{split_name}.shots"),
            f"baseline.{split_name}.shots",
            lambda s, _: _as_int(s.get("yaw_deg"), f"baseline.{split_name}.shots[].yaw_deg"),
        )
        c_shots = _index_dicts(
            _as_list(c_split.get("shots", []), f"candidate.{split_name}.shots"),
            f"candidate.{split_name}.shots",
            lambda s, _: _as_int(s.get("yaw_deg"), f"candidate.{split_name}.shots[].yaw_deg"),
        )
        for yaw in sorted(set(b_shots) | set(c_shots)):
            label = f"{split_name} yaw {yaw:+d}"
            if yaw not in c_shots:
                _record_missing(
                    diffs, report, "scalp_exposure", label, reason=f"Candidate missing shot {label}"
                )
                continue
            if yaw not in b_shots:
                continue
            bs = b_shots[yaw]
            cs = c_shots[yaw]
            b_errs = [_as_str(e, "error") for e in _as_list(bs.get("errors", []), "baseline.errors")]
            c_errs = [_as_str(e, "error") for e in _as_list(cs.get("errors", []), "candidate.errors")]
            b_patch = (
                _as_int(bs["crown_patch_px"], f"baseline.{label}.crown_patch_px")
                if bs.get("crown_patch_px") is not None
                else None
            )
            c_patch = (
                _as_int(cs["crown_patch_px"], f"candidate.{label}.crown_patch_px")
                if cs.get("crown_patch_px") is not None
                else None
            )
            _compare_scalp_entry(
                diffs,
                report,
                label,
                bs.get("scalp"),
                cs.get("scalp"),
                b_errs,
                c_errs,
                b_patch,
                c_patch,
            )
            other_new = sorted(e for e in (set(c_errs) - set(b_errs)) if e != "exposed scalp")
            if other_new:
                diffs.append(
                    MetricDiff(
                        report=report,
                        category="quality",
                        metric=f"{label} errors",
                        baseline=", ".join(b_errs) or "none",
                        candidate=", ".join(c_errs),
                        delta=f"+{len(other_new)}",
                        status="REGRESSION",
                        reason=f"{label} new errors: {', '.join(other_new)}",
                    )
                )

        b_pairs = _index_dicts(
            _as_list(b_split.get("pairs", []), f"baseline.{split_name}.pairs"),
            f"baseline.{split_name}.pairs",
            lambda p, _: _as_int(p.get("abs_yaw_deg"), f"baseline.{split_name}.pairs[].abs_yaw_deg"),
        )
        c_pairs = _index_dicts(
            _as_list(c_split.get("pairs", []), f"candidate.{split_name}.pairs"),
            f"candidate.{split_name}.pairs",
            lambda p, _: _as_int(p.get("abs_yaw_deg"), f"candidate.{split_name}.pairs[].abs_yaw_deg"),
        )
        for abs_yaw in sorted(b_pairs):
            label = f"{split_name} pair +/-{abs_yaw}"
            if abs_yaw not in c_pairs:
                _record_missing(
                    diffs, report, "quality", label, reason=f"Candidate missing symmetry pair {label}"
                )
                continue
            c_pair_pass = _as_bool(c_pairs[abs_yaw].get("passed"), f"candidate.{label}.passed")
            if not c_pair_pass:
                b_pair_pass = _as_bool(b_pairs[abs_yaw].get("passed"), f"baseline.{label}.passed")
                diffs.append(
                    MetricDiff(
                        report=report,
                        category="quality",
                        metric=label,
                        baseline=str(b_pair_pass).lower(),
                        candidate="false",
                        delta="FAIL",
                        status="REGRESSION",
                        reason=f"{label} symmetry check failed in candidate",
                    )
                )

    return diffs


def _timing_key(entry: dict[str, Any], index: int) -> tuple[str, str, str, str]:
    return (
        str(entry.get("time", f"idx{index}")),
        str(entry.get("weather", "")),
        str(entry.get("case", "")),
        str(entry.get("passes", "")),
    )


def _timing_label(key: tuple[str, str, str, str]) -> str:
    time_s, weather_s, case_s, passes_s = key
    head = f"{time_s}/{weather_s}" if weather_s else time_s
    tail = f"{case_s} ({passes_s})" if passes_s else case_s
    return f"{head} {tail}".strip()


def compare_render_qa(
    base: dict[str, Any],
    cand: dict[str, Any],
    thresholds: Thresholds,
) -> list[MetricDiff]:
    """Compare `--render-qa` (`render_report.json`) reports."""
    report = "render-qa"
    diffs: list[MetricDiff] = []

    if "replay_digest" in base or "replay_digest" in cand:
        _compare_digest(
            diffs, report, "replay_digest", base.get("replay_digest"), cand.get("replay_digest")
        )

    # Warn on mismatched render-qa run configuration / hardware / avatar.
    for meta_key in RENDER_METADATA_KEYS:
        if meta_key not in base and meta_key not in cand:
            continue
        bv = base.get(meta_key)
        cv = cand.get(meta_key)
        if bv != cv:
            b_disp = _short_digest(bv) if meta_key == "avatar_sha256" and isinstance(bv, str) else str(bv)
            c_disp = _short_digest(cv) if meta_key == "avatar_sha256" and isinstance(cv, str) else str(cv)
            diffs.append(
                MetricDiff(
                    report=report,
                    category="metadata",
                    metric=meta_key,
                    baseline=b_disp,
                    candidate=c_disp,
                    delta="MISMATCH",
                    status="WARN",
                    reason=f"render-qa {meta_key} mismatch ({b_disp} vs {c_disp})",
                )
            )

    b_failures_raw = base.get("failures")
    c_failures_raw = cand.get("failures")
    if "failures" in base:
        b_failures = [
            _as_str(f, "baseline.failure") for f in _as_list(b_failures_raw, "baseline.failures")
        ]
        if c_failures_raw is None:
            _record_missing(
                diffs,
                report,
                "failure",
                "failures",
                baseline=str(len(b_failures)),
                candidate="missing" if "failures" not in cand else "null",
                reason="Candidate missing render-qa failures list",
            )
            c_failures: list[str] | None = None
        else:
            c_failures = [
                _as_str(f, "candidate.failure") for f in _as_list(c_failures_raw, "candidate.failures")
            ]
    else:
        b_failures = []
        if c_failures_raw is None:
            c_failures = []
        else:
            c_failures = [
                _as_str(f, "candidate.failure") for f in _as_list(c_failures_raw, "candidate.failures")
            ]

    if c_failures is not None:
        if c_failures:
            diffs.append(
                MetricDiff(
                    report=report,
                    category="failure",
                    metric="failures",
                    baseline=str(len(b_failures)),
                    candidate=str(len(c_failures)),
                    delta=f"{len(c_failures) - len(b_failures):+d}",
                    status="REGRESSION",
                    reason="Candidate render-qa failures: " + "; ".join(c_failures[:5]),
                )
            )
        elif b_failures:
            diffs.append(
                MetricDiff(
                    report=report,
                    category="failure",
                    metric="failures",
                    baseline=str(len(b_failures)),
                    candidate="0",
                    delta=f"{-len(b_failures):+d}",
                    status="IMPROVED",
                )
            )
        else:
            diffs.append(
                MetricDiff(
                    report=report,
                    category="failure",
                    metric="failures",
                    baseline="0",
                    candidate="0",
                    delta="0",
                    status="PASS",
                )
            )

    optimized_raw = cand.get("optimized", False)
    optimized = _as_bool(optimized_raw, "candidate.optimized") if optimized_raw is not None else False
    target_p95_ms = (
        _as_number(cand["target_p95_ms"], "candidate.target_p95_ms")
        if cand.get("target_p95_ms") is not None
        else None
    )

    b_timing = _index_dicts(_as_list(base.get("timing", []), "baseline.timing"), "baseline.timing", _timing_key)
    c_timing_raw = cand.get("timing")
    if b_timing and c_timing_raw is None:
        _record_missing(
            diffs, report, "frame_time", "timing", baseline=f"{len(b_timing)} cases", candidate="null"
        )
        c_timing: dict[Any, dict[str, Any]] = {}
    else:
        c_timing = _index_dicts(_as_list(c_timing_raw or [], "candidate.timing"), "candidate.timing", _timing_key)

    for key in sorted(b_timing):
        label = _timing_label(key)
        if key not in c_timing:
            _record_missing(
                diffs,
                report,
                "frame_time",
                label,
                reason=f"Candidate missing timing case {label}",
            )
            continue
        be = b_timing[key]
        ce = c_timing[key]
        for field in ("p50_ms", "p95_ms"):
            if field not in be and field not in ce:
                continue
            if field in be and ce.get(field) is None:
                _record_missing(
                    diffs,
                    report,
                    "frame_time",
                    f"{label} {field}",
                    baseline=str(be[field]),
                    candidate="null",
                    reason=f"Candidate missing {label} {field}",
                )
                continue
            b_ms = _as_number(be.get(field), f"baseline.timing[{label}].{field}")
            c_ms = _as_number(ce.get(field), f"candidate.timing[{label}].{field}")
            if b_ms < 0.0 or c_ms < 0.0:
                raise ReportError(f"Negative frame time in {label}.{field}")
            pct = _pct_delta(b_ms, c_ms)
            budget_broken = (
                field == "p95_ms"
                and optimized
                and target_p95_ms is not None
                and b_ms <= target_p95_ms
                and c_ms > target_p95_ms
            )
            if (c_ms - b_ms > FLOAT_EPS and pct > thresholds.max_frame_regression_pct) or budget_broken:
                status = "REGRESSION"
                if budget_broken and pct <= thresholds.max_frame_regression_pct:
                    reason = (
                        f"{label} {field} exceeded release budget {target_p95_ms:.2f} ms "
                        f"({b_ms:.3f} -> {c_ms:.3f} ms)"
                    )
                else:
                    reason = (
                        f"{label} {field} regressed {_fmt_pct(pct)} "
                        f"({b_ms:.3f} -> {c_ms:.3f} ms, limit +{thresholds.max_frame_regression_pct:.2f}%)"
                    )
            elif c_ms < b_ms - FLOAT_EPS:
                status = "IMPROVED"
                reason = ""
            else:
                status = "PASS"
                reason = ""
            diffs.append(
                MetricDiff(
                    report=report,
                    category="frame_time",
                    metric=f"{label} {field}",
                    baseline=_fmt_float(b_ms, "ms"),
                    candidate=_fmt_float(c_ms, "ms"),
                    delta=_fmt_pct(pct),
                    status=status,
                    reason=reason,
                )
            )

    # Prepass holes check (all baseline cases must remain measured in candidate).
    b_holes = _index_dicts(
        _as_list(base.get("holes", []), "baseline.holes"),
        "baseline.holes",
        lambda e, _: (str(e.get("body")), str(e.get("blink")), str(e.get("view"))),
    )
    c_holes_raw = cand.get("holes")
    if b_holes and c_holes_raw is None:
        _record_missing(
            diffs, report, "prepass_holes", "holes", baseline=f"{len(b_holes)} cases", candidate="null"
        )
        c_holes: dict[Any, dict[str, Any]] = {}
    else:
        c_holes = _index_dicts(
            _as_list(c_holes_raw or [], "candidate.holes"),
            "candidate.holes",
            lambda e, _: (str(e.get("body")), str(e.get("blink")), str(e.get("view"))),
        )
    hole_changes = 0
    hole_max_px: int | None = None
    for key in sorted(b_holes):
        label = f"holes {'/'.join(key)}"
        if key not in c_holes:
            hole_changes += 1
            _record_missing(diffs, report, "prepass_holes", label, reason=f"Candidate missing {label}")
            continue
        b_px_raw = b_holes[key].get("holes_px")
        c_px_raw = c_holes[key].get("holes_px")
        if b_px_raw is None:
            if c_px_raw is not None:
                c_px = _as_int(c_px_raw, f"candidate.{label}.holes_px")
                hole_max_px = c_px if hole_max_px is None else max(hole_max_px, c_px)
            continue
        b_px = _as_int(b_px_raw, f"baseline.{label}.holes_px")
        if c_px_raw is None:
            hole_changes += 1
            _record_missing(
                diffs,
                report,
                "prepass_holes",
                f"{label} holes_px",
                baseline=f"{b_px} px",
                candidate="missing" if "holes_px" not in c_holes[key] else "null",
                reason=f"Candidate missing {label} holes_px",
            )
            continue
        c_px = _as_int(c_px_raw, f"candidate.{label}.holes_px")
        hole_max_px = c_px if hole_max_px is None else max(hole_max_px, c_px)
        if b_px != c_px:
            hole_changes += 1
            _compare_int_lower_is_better(diffs, report, "prepass_holes", label, b_px, c_px, unit="px")
    if b_holes and hole_changes == 0 and hole_max_px is not None:
        diffs.append(
            MetricDiff(
                report=report,
                category="prepass_holes",
                metric=f"holes ({len(b_holes)} cases)",
                baseline=f"max {hole_max_px} px",
                candidate=f"max {hole_max_px} px",
                delta="0",
                status="PASS",
            )
        )

    # Soft-tissue prepass / GPU-vs-CPU fit check.
    b_soft = _index_dicts(
        _as_list(base.get("soft_tissue", []), "baseline.soft_tissue"),
        "baseline.soft_tissue",
        lambda e, _: (str(e.get("view")), str(e.get("against"))),
    )
    c_soft_raw = cand.get("soft_tissue")
    if b_soft and c_soft_raw is None:
        _record_missing(
            diffs,
            report,
            "prepass_holes",
            "soft_tissue",
            baseline=f"{len(b_soft)} cases",
            candidate="null",
        )
        c_soft: dict[Any, dict[str, Any]] = {}
    else:
        c_soft = _index_dicts(
            _as_list(c_soft_raw or [], "candidate.soft_tissue"),
            "candidate.soft_tissue",
            lambda e, _: (str(e.get("view")), str(e.get("against"))),
        )
    for key in sorted(b_soft):
        label = f"soft_tissue {'/'.join(key)}"
        if key not in c_soft:
            _record_missing(diffs, report, "prepass_holes", label, reason=f"Candidate missing {label}")
            continue
        b_px_raw = b_soft[key].get("holes_px")
        c_px_raw = c_soft[key].get("holes_px")
        if b_px_raw is None:
            if c_px_raw is not None:
                _as_int(c_px_raw, f"candidate.{label}.holes_px")
            continue
        b_px = _as_int(b_px_raw, f"baseline.{label}.holes_px")
        if c_px_raw is None:
            _record_missing(
                diffs,
                report,
                "prepass_holes",
                f"{label} holes_px",
                baseline=f"{b_px} px",
                candidate="missing" if "holes_px" not in c_soft[key] else "null",
                reason=f"Candidate missing {label} holes_px",
            )
            continue
        c_px = _as_int(c_px_raw, f"candidate.{label}.holes_px")
        if b_px != c_px:
            _compare_int_lower_is_better(diffs, report, "prepass_holes", label, b_px, c_px, unit="px")

    # Scene prepass visible_px check.
    max_scene_px = _as_int(cand.get("max_scene_px", 20), "candidate.max_scene_px")
    b_scenes = _index_dicts(
        _as_list(base.get("scenes", []), "baseline.scenes"),
        "baseline.scenes",
        lambda e, _: (str(e.get("heading")), str(e.get("passes"))),
    )
    c_scenes_raw = cand.get("scenes")
    if b_scenes and c_scenes_raw is None:
        _record_missing(
            diffs, report, "prepass_holes", "scenes", baseline=f"{len(b_scenes)} cases", candidate="null"
        )
        c_scenes: dict[Any, dict[str, Any]] = {}
    else:
        c_scenes = _index_dicts(
            _as_list(c_scenes_raw or [], "candidate.scenes"),
            "candidate.scenes",
            lambda e, _: (str(e.get("heading")), str(e.get("passes"))),
        )
    for key in sorted(b_scenes):
        label = f"scene {key[0]} {key[1]}"
        if key not in c_scenes:
            _record_missing(diffs, report, "prepass_holes", label, reason=f"Candidate missing {label}")
            continue
        b_px_raw = b_scenes[key].get("visible_px")
        c_px_raw = c_scenes[key].get("visible_px")
        if b_px_raw is None:
            if c_px_raw is not None:
                _as_int(c_px_raw, f"candidate.{label}.visible_px")
            continue
        b_px = _as_int(b_px_raw, f"baseline.{label}.visible_px")
        if c_px_raw is None:
            _record_missing(
                diffs,
                report,
                "prepass_holes",
                f"{label} visible_px",
                baseline=f"{b_px} px",
                candidate="missing" if "visible_px" not in c_scenes[key] else "null",
                reason=f"Candidate missing {label} visible_px",
            )
            continue
        c_px = _as_int(c_px_raw, f"candidate.{label}.visible_px")
        if c_px > max_scene_px and c_px > b_px:
            diffs.append(
                MetricDiff(
                    report=report,
                    category="prepass_holes",
                    metric=f"{label} visible_px",
                    baseline=f"{b_px} px",
                    candidate=f"{c_px} px",
                    delta=f"+{c_px - b_px} px",
                    status="REGRESSION",
                    reason=f"{label} visible_px {c_px} > limit {max_scene_px}",
                )
            )
        elif c_px < b_px:
            diffs.append(
                MetricDiff(
                    report=report,
                    category="prepass_holes",
                    metric=f"{label} visible_px",
                    baseline=f"{b_px} px",
                    candidate=f"{c_px} px",
                    delta=f"{c_px - b_px} px",
                    status="IMPROVED",
                )
            )

    # Shading quality checks (body_shade & face_shade) + look section presence.
    b_body_shade = base.get("body_shade")
    c_body_shade = cand.get("body_shade")
    if b_body_shade is not None:
        b_bs = _as_dict(b_body_shade, "baseline.body_shade")
        if c_body_shade is None:
            _record_missing(
                diffs,
                report,
                "shading",
                "body_shade",
                baseline="present",
                candidate="null",
                reason="Candidate missing body_shade measurement",
            )
        else:
            c_bs = _as_dict(c_body_shade, "candidate.body_shade")
            min_drop = _as_number(cand.get("min_shade_drop_pct", 35.0), "candidate.min_shade_drop_pct")
            b_drop = _as_number(b_bs.get("drop_pct"), "baseline.body_shade.drop_pct")
            c_drop = _as_number(c_bs.get("drop_pct"), "candidate.body_shade.drop_pct")
            if c_drop < min_drop:
                diffs.append(
                    MetricDiff(
                        report=report,
                        category="shading",
                        metric="body_shade.drop_pct",
                        baseline=f"{b_drop:.2f}%",
                        candidate=f"{c_drop:.2f}%",
                        delta=f"{c_drop - b_drop:+.2f}pp",
                        status="REGRESSION",
                        reason=f"body_shade.drop_pct {c_drop:.2f}% below minimum {min_drop:.2f}%",
                    )
                )
    elif c_body_shade is not None:
        _as_dict(c_body_shade, "candidate.body_shade")

    b_face_shade = _as_list(base.get("face_shade", []), "baseline.face_shade")
    c_face_raw = cand.get("face_shade")
    if b_face_shade:
        if c_face_raw is None:
            _record_missing(
                diffs,
                report,
                "shading",
                "face_shade",
                baseline=f"{len(b_face_shade)} stops",
                candidate="null",
                reason="Candidate missing face_shade measurements",
            )
        else:
            c_face_shade = _as_list(c_face_raw, "candidate.face_shade")
            if len(c_face_shade) < len(b_face_shade):
                _record_missing(
                    diffs,
                    report,
                    "shading",
                    "face_shade",
                    baseline=f"{len(b_face_shade)} stops",
                    candidate=f"{len(c_face_shade)} stops",
                    reason=(
                        f"Candidate dropped face_shade stops "
                        f"({len(b_face_shade)} -> {len(c_face_shade)})"
                    ),
                )
            else:
                max_face_step = _as_number(cand.get("max_face_step", 0.5), "candidate.max_face_step")
                b_step = max(
                    _as_number(_as_dict(s, "baseline.face_shade[]").get("max_step"), "baseline.face_shade.max_step")
                    for s in b_face_shade
                )
                c_step = max(
                    _as_number(_as_dict(s, "candidate.face_shade[]").get("max_step"), "candidate.face_shade.max_step")
                    for s in c_face_shade
                )
                if c_step > max_face_step:
                    diffs.append(
                        MetricDiff(
                            report=report,
                            category="shading",
                            metric="face_shade.max_step",
                            baseline=_fmt_float(b_step),
                            candidate=_fmt_float(c_step),
                            delta=f"{c_step - b_step:+.3f}",
                            status="REGRESSION",
                            reason=f"face_shade max_step {c_step:.3f} exceeds limit {max_face_step:.3f}",
                        )
                    )
    elif c_face_raw is not None:
        _as_list(c_face_raw, "candidate.face_shade")

    b_look = base.get("look")
    c_look = cand.get("look")
    if b_look is not None:
        _as_dict(b_look, "baseline.look")
        if c_look is None:
            _record_missing(
                diffs,
                report,
                "quality",
                "look",
                baseline="present",
                candidate="null",
                reason="Candidate missing look measurements",
            )
        else:
            _as_dict(c_look, "candidate.look")
    elif c_look is not None:
        _as_dict(c_look, "candidate.look")

    return diffs


def _compare_motion_samples(
    diffs: list[MetricDiff],
    report: str,
    base_samples: list[Any],
    cand_samples: list[Any],
) -> None:
    if len(base_samples) != len(cand_samples):
        diffs.append(
            MetricDiff(
                report=report,
                category="replay_digest",
                metric="samples.replay_digest",
                baseline=f"{len(base_samples)} samples",
                candidate=f"{len(cand_samples)} samples",
                delta=f"{len(cand_samples) - len(base_samples):+d}",
                status="REGRESSION",
                reason=f"Sample count mismatch ({len(base_samples)} -> {len(cand_samples)})",
            )
        )
        return

    drifts = 0
    first_drift_msg = ""
    b_max_err: float | None = None
    c_max_err: float | None = None
    c_max_err_idx: int | None = None
    b_invalid = 0
    c_invalid = 0
    missing_solver_err_count = 0
    missing_solver_inv_count = 0

    for idx, (raw_b, raw_c) in enumerate(zip(base_samples, cand_samples)):
        bs = _as_dict(raw_b, f"baseline.samples[{idx}]")
        cs = _as_dict(raw_c, f"candidate.samples[{idx}]")
        b_tick = _as_int(bs.get("tick"), f"baseline.samples[{idx}].tick")
        c_tick = _as_int(cs.get("tick"), f"candidate.samples[{idx}].tick")
        b_dig = _as_nonempty_str(bs.get("replay_digest"), f"baseline.samples[{idx}].replay_digest")
        c_dig = _as_nonempty_str(cs.get("replay_digest"), f"candidate.samples[{idx}].replay_digest")
        if b_tick != c_tick or b_dig != c_dig:
            drifts += 1
            if not first_drift_msg:
                if b_tick != c_tick:
                    first_drift_msg = f"sample {idx} tick mismatch ({b_tick} -> {c_tick})"
                else:
                    first_drift_msg = (
                        f"sample {idx} (tick {b_tick}) BLAKE3 replay_digest drifted "
                        f"({b_dig} -> {c_dig})"
                    )
        b_solver = bs.get("solver")
        c_solver = cs.get("solver")
        if b_solver is not None:
            b_sd = _as_dict(b_solver, f"baseline.samples[{idx}].solver")
            b_inv_raw = b_sd.get("invalid")
            b_err_raw = b_sd.get("max_length_error_mm")
            b_inv = (
                _as_bool(b_inv_raw, f"baseline.samples[{idx}].solver.invalid")
                if b_inv_raw is not None
                else None
            )
            b_err = (
                _as_number(b_err_raw, f"baseline.samples[{idx}].solver.max_length_error_mm")
                if b_err_raw is not None
                else None
            )
            if b_inv:
                b_invalid += 1
            if b_err is not None:
                b_max_err = b_err if b_max_err is None else max(b_max_err, b_err)

            if c_solver is None:
                if b_inv is not None:
                    missing_solver_inv_count += 1
                if b_err is not None:
                    missing_solver_err_count += 1
                _record_missing(
                    diffs,
                    report,
                    "spring_solver",
                    f"samples[{idx}].solver",
                    baseline="present",
                    candidate="missing" if "solver" not in cs else "null",
                    reason=f"Candidate missing samples[{idx}].solver",
                )
                continue

            c_sd = _as_dict(c_solver, f"candidate.samples[{idx}].solver")
            c_inv_raw = c_sd.get("invalid")
            c_err_raw = c_sd.get("max_length_error_mm")

            if b_inv is not None:
                if c_inv_raw is None:
                    missing_solver_inv_count += 1
                    _record_missing(
                        diffs,
                        report,
                        "spring_solver",
                        f"samples[{idx}].solver.invalid",
                        baseline=str(b_inv).lower(),
                        candidate="missing" if "invalid" not in c_sd else "null",
                        reason=f"Candidate missing samples[{idx}].solver.invalid",
                    )
                else:
                    c_inv = _as_bool(c_inv_raw, f"candidate.samples[{idx}].solver.invalid")
                    if c_inv:
                        c_invalid += 1
                        diffs.append(
                            MetricDiff(
                                report=report,
                                category="spring_solver",
                                metric=f"samples[{idx}].solver.invalid",
                                baseline=str(b_inv).lower(),
                                candidate="true",
                                delta="FAIL",
                                status="REGRESSION",
                                reason=f"XPBD solver invalid at samples[{idx}]",
                            )
                        )
            elif c_inv_raw is not None:
                c_inv = _as_bool(c_inv_raw, f"candidate.samples[{idx}].solver.invalid")
                if c_inv:
                    c_invalid += 1
                    diffs.append(
                        MetricDiff(
                            report=report,
                            category="spring_solver",
                            metric=f"samples[{idx}].solver.invalid",
                            baseline="null",
                            candidate="true",
                            delta="FAIL",
                            status="REGRESSION",
                            reason=f"XPBD solver invalid at samples[{idx}]",
                        )
                    )

            if b_err is not None:
                if c_err_raw is None:
                    missing_solver_err_count += 1
                    _record_missing(
                        diffs,
                        report,
                        "spring_solver",
                        f"samples[{idx}].solver.max_length_error_mm",
                        baseline=_fmt_float(b_err, "mm"),
                        candidate="missing" if "max_length_error_mm" not in c_sd else "null",
                        reason=f"Candidate missing samples[{idx}].solver.max_length_error_mm",
                    )
                else:
                    c_err = _as_number(
                        c_err_raw,
                        f"candidate.samples[{idx}].solver.max_length_error_mm",
                    )
                    if c_max_err is None or c_err > c_max_err:
                        c_max_err = c_err
                        c_max_err_idx = idx
            elif c_err_raw is not None:
                c_err = _as_number(
                    c_err_raw,
                    f"candidate.samples[{idx}].solver.max_length_error_mm",
                )
                if c_max_err is None or c_err > c_max_err:
                    c_max_err = c_err
                    c_max_err_idx = idx
        elif c_solver is not None:
            c_sd = _as_dict(c_solver, f"candidate.samples[{idx}].solver")
            c_inv_raw = c_sd.get("invalid")
            if c_inv_raw is not None:
                c_inv = _as_bool(c_inv_raw, f"candidate.samples[{idx}].solver.invalid")
                if c_inv:
                    c_invalid += 1
                    diffs.append(
                        MetricDiff(
                            report=report,
                            category="spring_solver",
                            metric=f"samples[{idx}].solver.invalid",
                            baseline="null",
                            candidate="true",
                            delta="FAIL",
                            status="REGRESSION",
                            reason=f"XPBD solver invalid at samples[{idx}]",
                        )
                    )
            c_err_raw = c_sd.get("max_length_error_mm")
            if c_err_raw is not None:
                c_err = _as_number(
                    c_err_raw,
                    f"candidate.samples[{idx}].solver.max_length_error_mm",
                )
                if c_max_err is None or c_err > c_max_err:
                    c_max_err = c_err
                    c_max_err_idx = idx

    if drifts > 0:
        diffs.append(
            MetricDiff(
                report=report,
                category="replay_digest",
                metric="samples.replay_digest",
                baseline=f"{len(base_samples)} samples",
                candidate=f"{len(cand_samples) - drifts}/{len(cand_samples)} match",
                delta=f"{drifts} DRIFT",
                status="REGRESSION",
                reason=f"{drifts} sample(s) drifted; first: {first_drift_msg}",
            )
        )
    else:
        diffs.append(
            MetricDiff(
                report=report,
                category="replay_digest",
                metric="samples.replay_digest",
                baseline=f"{len(base_samples)} samples",
                candidate=f"{len(cand_samples)}/{len(cand_samples)} match",
                delta="MATCH",
                status="PASS",
            )
        )

    if b_invalid > 0 and c_invalid == 0 and missing_solver_inv_count == 0:
        _compare_int_lower_is_better(
            diffs, report, "spring_solver", "solver.invalid_samples", b_invalid, c_invalid
        )

    if c_max_err is not None and c_max_err > MAX_SPRING_LENGTH_ERROR_MM:
        idx_note = f" at samples[{c_max_err_idx}]" if c_max_err_idx is not None else ""
        diffs.append(
            MetricDiff(
                report=report,
                category="spring_solver",
                metric="solver.max_length_error_mm",
                baseline=_fmt_float(b_max_err, "mm") if b_max_err is not None else "null",
                candidate=_fmt_float(c_max_err, "mm"),
                delta=_fmt_pct(_pct_delta(b_max_err, c_max_err)) if b_max_err is not None else "FAIL",
                status="REGRESSION",
                reason=(
                    f"Spring length error {c_max_err:.4f} mm{idx_note} exceeds "
                    f"{MAX_SPRING_LENGTH_ERROR_MM} mm limit"
                ),
            )
        )
    elif (
        missing_solver_err_count == 0
        and b_max_err is not None
        and c_max_err is not None
        and c_max_err < b_max_err - FLOAT_EPS
    ):
        diffs.append(
            MetricDiff(
                report=report,
                category="spring_solver",
                metric="solver.max_length_error_mm",
                baseline=_fmt_float(b_max_err, "mm"),
                candidate=_fmt_float(c_max_err, "mm"),
                delta=_fmt_pct(_pct_delta(b_max_err, c_max_err)),
                status="IMPROVED",
            )
        )


def _compare_motion_continuity(
    diffs: list[MetricDiff],
    report: str,
    base: dict[str, Any],
    cand: dict[str, Any],
    thresholds: Thresholds,
) -> None:
    _compare_verdict(
        diffs,
        report,
        "joint_continuity",
        "joint_continuity_pass",
        base.get("joint_continuity_pass"),
        cand.get("joint_continuity_pass"),
    )

    b_jc = base.get("joint_continuity")
    c_jc = cand.get("joint_continuity")
    if b_jc is None:
        if c_jc is not None:
            _as_dict(c_jc, "candidate.joint_continuity")
        return
    b_jc_d = _as_dict(b_jc, "baseline.joint_continuity")
    if c_jc is None:
        _record_missing(
            diffs,
            report,
            "joint_continuity",
            "joint_continuity",
            baseline="present",
            candidate="null",
            reason="Candidate missing joint_continuity measurements",
        )
        return
    c_jc_d = _as_dict(c_jc, "candidate.joint_continuity")

    for clip in CONTINUITY_CLIPS:
        bc = b_jc_d.get(clip)
        cc = c_jc_d.get(clip)
        if bc is None and cc is None:
            continue
        if bc is not None and cc is None:
            _record_missing(
                diffs,
                report,
                "joint_continuity",
                f"continuity.{clip}",
                baseline="measured",
                candidate="null",
                reason=f"continuity.{clip} unmeasured in candidate",
            )
            continue
        if bc is None:
            _as_dict(cc, f"candidate.joint_continuity.{clip}")
            continue
        bc_d = _as_dict(bc, f"baseline.joint_continuity.{clip}")
        cc_d = _as_dict(cc, f"candidate.joint_continuity.{clip}")
        b_pass_raw = bc_d.get("passed")
        c_pass_raw = cc_d.get("passed")
        if b_pass_raw is not None:
            b_clip_pass = _as_bool(b_pass_raw, f"baseline.joint_continuity.{clip}.passed")
            if c_pass_raw is None:
                _record_missing(
                    diffs,
                    report,
                    "joint_continuity",
                    f"continuity.{clip}.passed",
                    baseline=str(b_clip_pass).lower(),
                    candidate="missing" if "passed" not in cc_d else "null",
                    reason=(
                        f"continuity.{clip}.passed missing/null in candidate "
                        f"(baseline {str(b_clip_pass).lower()})"
                    ),
                )
            else:
                c_clip_pass = _as_bool(c_pass_raw, f"candidate.joint_continuity.{clip}.passed")
                if not c_clip_pass:
                    errs = [_as_str(e, "error") for e in _as_list(cc_d.get("errors", []), "errors")]
                    diffs.append(
                        MetricDiff(
                            report=report,
                            category="joint_continuity",
                            metric=f"continuity.{clip}.passed",
                            baseline=str(b_clip_pass).lower(),
                            candidate="false",
                            delta="FAIL",
                            status="REGRESSION",
                            reason=f"continuity.{clip} failed: {'; '.join(errs) or 'exceeded limit'}",
                        )
                    )
        elif c_pass_raw is not None:
            c_clip_pass = _as_bool(c_pass_raw, f"candidate.joint_continuity.{clip}.passed")
            if not c_clip_pass:
                errs = [_as_str(e, "error") for e in _as_list(cc_d.get("errors", []), "errors")]
                diffs.append(
                    MetricDiff(
                        report=report,
                        category="joint_continuity",
                        metric=f"continuity.{clip}.passed",
                        baseline="null",
                        candidate="false",
                        delta="FAIL",
                        status="REGRESSION",
                        reason=f"continuity.{clip} failed: {'; '.join(errs) or 'exceeded limit'}",
                    )
                )

        b_pj = _as_dict(bc_d.get("peak_jump", {}), f"baseline.joint_continuity.{clip}.peak_jump")
        c_pj = _as_dict(cc_d.get("peak_jump", {}), f"candidate.joint_continuity.{clip}.peak_jump")
        for group in ("legs", "body"):
            bg = b_pj.get(group)
            cg = c_pj.get(group)
            if bg is None and cg is None:
                continue
            if bg is not None and cg is None:
                _record_missing(
                    diffs,
                    report,
                    "joint_continuity",
                    f"continuity.{clip}.{group}_jump",
                    baseline="measured",
                    candidate="null",
                    reason=f"continuity.{clip}.peak_jump.{group} unmeasured in candidate",
                )
                continue
            if bg is None:
                _as_dict(cg, f"candidate.{clip}.{group}")
                continue
            b_radps = _as_number(_as_dict(bg, f"baseline.{clip}.{group}").get("radps"), "radps")
            c_radps = _as_number(_as_dict(cg, f"candidate.{clip}.{group}").get("radps"), "radps")
            _compare_lower_is_better(
                diffs,
                report,
                "joint_continuity",
                f"continuity.{clip}.{group}_jump",
                b_radps,
                c_radps,
                thresholds.max_continuity_regression_pct,
                unit="rad/s",
            )

        b_seam = bc_d.get("seam_step_deg")
        c_seam = cc_d.get("seam_step_deg")
        if b_seam is not None and c_seam is None:
            _record_missing(
                diffs,
                report,
                "joint_continuity",
                f"continuity.{clip}.seam_step_deg",
                baseline=_fmt_float(_as_number(b_seam, "baseline.seam_step_deg"), "deg"),
                candidate="null",
                reason=f"continuity.{clip}.seam_step_deg unmeasured in candidate",
            )
        elif b_seam is not None and c_seam is not None:
            _compare_lower_is_better(
                diffs,
                report,
                "joint_continuity",
                f"continuity.{clip}.seam_step_deg",
                _as_number(b_seam, "baseline.seam_step_deg"),
                _as_number(c_seam, "candidate.seam_step_deg"),
                thresholds.max_continuity_regression_pct,
                unit="deg",
            )


def _compare_motion_layers(
    diffs: list[MetricDiff],
    report: str,
    base: dict[str, Any],
    cand: dict[str, Any],
) -> None:
    # 1. soft_tissue.layers (SoftTissue::report().layers)
    b_st = base.get("soft_tissue")
    c_st = cand.get("soft_tissue")
    if b_st is not None:
        b_st_d = _as_dict(b_st, "baseline.soft_tissue")
        if c_st is None:
            _record_missing(
                diffs,
                report,
                "crossed_layer",
                "soft_tissue",
                baseline="present",
                candidate="null",
                reason="Candidate missing soft_tissue measurements",
            )
        else:
            c_st_d = _as_dict(c_st, "candidate.soft_tissue")
            b_layers = b_st_d.get("layers")
            c_layers = c_st_d.get("layers")
            if b_layers is not None:
                bl = _as_dict(b_layers, "baseline.soft_tissue.layers")
                if c_layers is None:
                    _record_missing(
                        diffs,
                        report,
                        "crossed_layer",
                        "soft_tissue.layers",
                        baseline="present",
                        candidate="null",
                        reason="Candidate missing soft_tissue.layers measurement",
                    )
                else:
                    cl = _as_dict(c_layers, "candidate.soft_tissue.layers")
                    b_crossed_raw = bl.get("crossed")
                    c_crossed_raw = cl.get("crossed")
                    if b_crossed_raw is not None:
                        b_crossed = _as_int(b_crossed_raw, "baseline.soft_tissue.layers.crossed")
                        if c_crossed_raw is None:
                            _record_missing(
                                diffs,
                                report,
                                "crossed_layer",
                                "soft_tissue.layers.crossed",
                                baseline=str(b_crossed),
                                candidate="missing" if "crossed" not in cl else "null",
                                reason="Candidate missing soft_tissue.layers.crossed",
                            )
                        else:
                            c_crossed = _as_int(c_crossed_raw, "candidate.soft_tissue.layers.crossed")
                            _compare_int_lower_is_better(
                                diffs,
                                report,
                                "crossed_layer",
                                "soft_tissue.layers.crossed",
                                b_crossed,
                                c_crossed,
                            )
                    elif c_crossed_raw is not None:
                        c_crossed = _as_int(c_crossed_raw, "candidate.soft_tissue.layers.crossed")
                        if c_crossed > 0:
                            _compare_int_lower_is_better(
                                diffs,
                                report,
                                "crossed_layer",
                                "soft_tissue.layers.crossed",
                                0,
                                c_crossed,
                            )
                    if "least_open_share" in bl:
                        if cl.get("least_open_share") is None:
                            _record_missing(
                                diffs,
                                report,
                                "crossed_layer",
                                "soft_tissue.layers.least_open_share",
                                baseline=_fmt_float(
                                    _as_number(bl["least_open_share"], "baseline.soft_tissue.layers.least_open_share")
                                ),
                                candidate="null",
                            )
                        else:
                            b_open = _as_number(
                                bl["least_open_share"], "baseline.soft_tissue.layers.least_open_share"
                            )
                            c_open = _as_number(
                                cl["least_open_share"], "candidate.soft_tissue.layers.least_open_share"
                            )
                            delta = c_open - b_open
                            if c_open <= 0.0 < b_open or delta < -MAX_OPEN_SHARE_REGRESSION:
                                status = "REGRESSION"
                                reason = (
                                    f"soft_tissue.layers.least_open_share dropped "
                                    f"({b_open:.4f} -> {c_open:.4f})"
                                )
                            elif delta > MAX_OPEN_SHARE_REGRESSION:
                                status = "IMPROVED"
                                reason = ""
                            else:
                                status = "PASS"
                                reason = ""
                            diffs.append(
                                MetricDiff(
                                    report=report,
                                    category="crossed_layer",
                                    metric="soft_tissue.layers.least_open_share",
                                    baseline=_fmt_float(b_open),
                                    candidate=_fmt_float(c_open),
                                    delta=f"{delta:+.4f}",
                                    status=status,
                                    reason=reason,
                                )
                            )
            elif c_layers is not None:
                _as_dict(c_layers, "candidate.soft_tissue.layers")
    elif c_st is not None:
        _as_dict(c_st, "candidate.soft_tissue")

    # 2. regional & regional.cloth (cloth::Stats)
    b_reg = base.get("regional")
    c_reg = cand.get("regional")
    if b_reg is not None:
        b_reg_d = _as_dict(b_reg, "baseline.regional")
        if c_reg is None:
            _record_missing(
                diffs,
                report,
                "crossed_layer",
                "regional",
                baseline="present",
                candidate="null",
                reason="Candidate missing regional measurements",
            )
            return
        c_reg_d = _as_dict(c_reg, "candidate.regional")

        b_cloth = b_reg_d.get("cloth")
        c_cloth = c_reg_d.get("cloth")
        if b_cloth is not None:
            b_cloth_d = _as_dict(b_cloth, "baseline.regional.cloth")
            if c_cloth is None:
                _record_missing(
                    diffs,
                    report,
                    "crossed_layer",
                    "regional.cloth",
                    baseline="present",
                    candidate="null",
                    reason="Candidate missing regional.cloth measurements",
                )
            else:
                c_cloth_d = _as_dict(c_cloth, "candidate.regional.cloth")
                for gap_key in ("min_layer_gap_mm", "min_cloth_body_gap_mm"):
                    b_gap = b_cloth_d.get(gap_key)
                    c_gap = c_cloth_d.get(gap_key)
                    if b_gap is None:
                        continue
                    bg = _as_number(b_gap, f"baseline.regional.cloth.{gap_key}")
                    if c_gap is None:
                        _record_missing(
                            diffs,
                            report,
                            "crossed_layer",
                            f"regional.cloth.{gap_key}",
                            baseline=_fmt_float(bg, "mm"),
                            candidate="null",
                            reason=f"Candidate missing regional.cloth.{gap_key}",
                        )
                        continue
                    cg = _as_number(c_gap, f"candidate.regional.cloth.{gap_key}")
                    delta = cg - bg
                    if cg < 0.0 or delta < -MAX_CLEARANCE_REGRESSION_MM:
                        status = "REGRESSION"
                        reason = (
                            f"regional.cloth.{gap_key} regressed ({bg:.3f} -> {cg:.3f} mm)"
                            + (" (crossed/penetrated)" if cg < 0.0 else "")
                        )
                    elif delta > FLOAT_EPS:
                        status = "IMPROVED"
                        reason = ""
                    else:
                        status = "PASS"
                        reason = ""
                    diffs.append(
                        MetricDiff(
                            report=report,
                            category="crossed_layer",
                            metric=f"regional.cloth.{gap_key}",
                            baseline=_fmt_float(bg, "mm"),
                            candidate=_fmt_float(cg, "mm"),
                            delta=f"{delta:+.3f} mm",
                            status=status,
                            reason=reason,
                        )
                    )
        elif c_cloth is not None:
            _as_dict(c_cloth, "candidate.regional.cloth")

        if b_reg_d.get("unverified_sweeps") is not None:
            b_unv = _as_int(b_reg_d["unverified_sweeps"], "baseline.regional.unverified_sweeps")
            if c_reg_d.get("unverified_sweeps") is None:
                _record_missing(
                    diffs,
                    report,
                    "crossed_layer",
                    "regional.unverified_sweeps",
                    baseline=str(b_unv),
                    candidate="null",
                )
            else:
                c_unv = _as_int(c_reg_d["unverified_sweeps"], "candidate.regional.unverified_sweeps")
                if b_unv != c_unv or c_unv > 0:
                    _compare_int_lower_is_better(
                        diffs, report, "crossed_layer", "regional.unverified_sweeps", b_unv, c_unv
                    )
    elif c_reg is not None:
        _as_dict(c_reg, "candidate.regional")


def compare_motion_qa(
    base: dict[str, Any],
    cand: dict[str, Any],
    thresholds: Thresholds,
) -> list[MetricDiff]:
    """Compare `--motion-qa` (`motion_report.json`) reports."""
    report = "motion-qa"
    diffs: list[MetricDiff] = []

    b_fail = base.get("failure")
    c_fail = cand.get("failure")
    if c_fail is not None:
        diffs.append(
            MetricDiff(
                report=report,
                category="failure",
                metric="failure",
                baseline=str(b_fail) if b_fail is not None else "none",
                candidate=str(c_fail),
                delta="FAIL",
                status="REGRESSION",
                reason=f"Candidate motion-qa failed: {c_fail}",
            )
        )
    elif b_fail is not None:
        diffs.append(
            MetricDiff(
                report=report,
                category="failure",
                metric="failure",
                baseline=str(b_fail),
                candidate="none",
                delta="FIXED",
                status="IMPROVED",
            )
        )

    _compare_digest(diffs, report, "atlas_digest", base.get("atlas_digest"), cand.get("atlas_digest"))
    if "replay_digest" in base or "replay_digest" in cand:
        _compare_digest(
            diffs, report, "replay_digest", base.get("replay_digest"), cand.get("replay_digest")
        )

    _compare_motion_samples(
        diffs,
        report,
        _as_list(base.get("samples", []), "baseline.samples"),
        _as_list(cand.get("samples", []), "candidate.samples"),
    )

    if base.get("skipped_ticks") is not None:
        b_skip = _as_int(base["skipped_ticks"], "baseline.skipped_ticks")
        if cand.get("skipped_ticks") is None:
            _record_missing(
                diffs, report, "replay_digest", "skipped_ticks", baseline=str(b_skip), candidate="null"
            )
        else:
            c_skip = _as_int(cand["skipped_ticks"], "candidate.skipped_ticks")
            if b_skip != c_skip or c_skip > 0:
                _compare_int_lower_is_better(
                    diffs, report, "replay_digest", "skipped_ticks", b_skip, c_skip
                )

    _compare_motion_continuity(diffs, report, base, cand, thresholds)
    _compare_motion_layers(diffs, report, base, cand)

    # Turntable tune/holdout verdicts and scalp exposure per angle.
    for key in ("tune_pass", "holdout_pass"):
        _compare_verdict(diffs, report, "scalp_exposure", key, base.get(key), cand.get(key))

    b_angles = _index_dicts(
        _as_list(base.get("angles", []), "baseline.angles"),
        "baseline.angles",
        lambda a, _: (str(a.get("split", "")), _as_int(a.get("yaw_deg"), "baseline.angles[].yaw_deg")),
    )
    c_angles_raw = cand.get("angles")
    if b_angles and c_angles_raw is None:
        _record_missing(
            diffs, report, "scalp_exposure", "angles", baseline=f"{len(b_angles)} angles", candidate="null"
        )
        c_angles: dict[Any, dict[str, Any]] = {}
    else:
        c_angles = _index_dicts(
            _as_list(c_angles_raw or [], "candidate.angles"),
            "candidate.angles",
            lambda a, _: (str(a.get("split", "")), _as_int(a.get("yaw_deg"), "candidate.angles[].yaw_deg")),
        )

    for key in sorted(set(b_angles) | set(c_angles)):
        split, yaw = key
        label = f"{split} yaw {yaw:+d}".strip()
        if key not in c_angles:
            _record_missing(
                diffs, report, "scalp_exposure", label, reason=f"Candidate missing angle {label}"
            )
            continue
        if key not in b_angles:
            continue
        ba = b_angles[key]
        ca = c_angles[key]
        b_errs = [_as_str(e, "error") for e in _as_list(ba.get("errors", []), "baseline.angles[].errors")]
        c_errs = [_as_str(e, "error") for e in _as_list(ca.get("errors", []), "candidate.angles[].errors")]
        _compare_scalp_entry(diffs, report, label, ba.get("scalp"), ca.get("scalp"), b_errs, c_errs)

        b_framing = ba.get("framing")
        c_framing = ca.get("framing")
        b_f_dict = _as_dict(b_framing, f"baseline.{label}.framing") if b_framing is not None else None
        c_f_dict = _as_dict(c_framing, f"candidate.{label}.framing") if c_framing is not None else None
        if b_f_dict is not None and c_f_dict is None:
            _record_missing(
                diffs,
                report,
                "quality",
                f"{label} framing",
                baseline=str(b_f_dict.get("passed", "present")).lower(),
                candidate="null",
                reason=f"{label} framing measurement missing in candidate",
            )
        elif c_f_dict is not None:
            c_f_pass = _as_bool(c_f_dict.get("passed"), f"candidate.{label}.framing.passed")
            if not c_f_pass:
                b_f_txt = (
                    str(_as_bool(b_f_dict.get("passed"), f"baseline.{label}.framing.passed")).lower()
                    if b_f_dict is not None and b_f_dict.get("passed") is not None
                    else "null"
                )
                diffs.append(
                    MetricDiff(
                        report=report,
                        category="quality",
                        metric=f"{label} framing",
                        baseline=b_f_txt,
                        candidate="false",
                        delta="FAIL",
                        status="REGRESSION",
                        reason=f"{label} framing check failed in candidate",
                    )
                )

    return diffs


def compare_report_objects(
    base: dict[str, Any],
    cand: dict[str, Any],
    thresholds: Thresholds = Thresholds(),
    base_name: str = "baseline",
    cand_name: str = "candidate",
) -> tuple[str, list[MetricDiff]]:
    """Compare two loaded QA report JSON dicts of matching schema."""
    base_kind = detect_report_kind(base, base_name)
    cand_kind = detect_report_kind(cand, cand_name)
    if base_kind != cand_kind:
        raise ReportError(
            f"Report type mismatch: baseline ({base_name}) is {base_kind}, "
            f"candidate ({cand_name}) is {cand_kind}"
        )
    if base_kind == "qa-suite":
        return base_kind, compare_qa_suite(base, cand, thresholds)
    if base_kind == "qa-holdout":
        return base_kind, compare_qa_holdout(base, cand, thresholds)
    if base_kind == "render-qa":
        return base_kind, compare_render_qa(base, cand, thresholds)
    if base_kind == "motion-qa":
        return base_kind, compare_motion_qa(base, cand, thresholds)
    raise ReportError(f"Unsupported report kind: {base_kind}")


def _discover_reports_in_dir(root: Path) -> dict[str, Path]:
    """Find known Elnath QA JSON reports in a directory (depth <= 1, no symlink recursion)."""
    found: dict[str, Path] = {}
    try:
        entries = sorted(os.scandir(root), key=lambda e: e.name)
    except OSError as exc:
        raise ReportError(f"Cannot list directory {root}: {exc}") from exc

    for entry in entries:
        if entry.is_file(follow_symlinks=False) and entry.name in KNOWN_REPORT_FILENAMES:
            found[entry.name] = Path(entry.path)
        elif entry.is_dir(follow_symlinks=False):
            try:
                sub_entries = sorted(os.scandir(entry.path), key=lambda e: e.name)
            except OSError:
                continue
            for sub in sub_entries:
                if sub.is_file(follow_symlinks=False) and sub.name in KNOWN_REPORT_FILENAMES:
                    found[f"{entry.name}/{sub.name}"] = Path(sub.path)
    return found


def compare_paths(
    baseline: Path,
    candidate: Path,
    thresholds: Thresholds = Thresholds(),
) -> dict[str, Any]:
    """Compare a baseline file or directory against a candidate file or directory."""
    if not baseline.exists():
        raise ReportError(f"Baseline path does not exist: {baseline}")
    if not candidate.exists():
        raise ReportError(f"Candidate path does not exist: {candidate}")

    diffs: list[MetricDiff] = []
    report_kinds: list[str] = []

    if baseline.is_file() and candidate.is_file():
        b_obj = load_json_report(baseline)
        c_obj = load_json_report(candidate)
        kind, pair_diffs = compare_report_objects(
            b_obj, c_obj, thresholds, str(baseline), str(candidate)
        )
        report_kinds.append(kind)
        diffs.extend(pair_diffs)
    elif baseline.is_dir() and candidate.is_dir():
        b_files = _discover_reports_in_dir(baseline)
        c_files = _discover_reports_in_dir(candidate)
        if not b_files and not c_files:
            raise ReportError(
                f"No Elnath QA reports ({', '.join(KNOWN_REPORT_FILENAMES)}) found in "
                f"{baseline} or {candidate}"
            )
        for rel in sorted(set(b_files) | set(c_files)):
            if rel not in c_files:
                _record_missing(
                    diffs,
                    rel,
                    "missing_report",
                    rel,
                    reason=f"Candidate directory missing report {rel}",
                )
                continue
            if rel not in b_files:
                diffs.append(
                    MetricDiff(
                        report=rel,
                        category="extra_report",
                        metric=rel,
                        baseline="missing",
                        candidate="present",
                        delta="ADDED",
                        status="INFO",
                    )
                )
                continue
            b_obj = load_json_report(b_files[rel])
            c_obj = load_json_report(c_files[rel])
            kind, pair_diffs = compare_report_objects(
                b_obj, c_obj, thresholds, str(b_files[rel]), str(c_files[rel])
            )
            if kind not in report_kinds:
                report_kinds.append(kind)
            diffs.extend(pair_diffs)
    else:
        if baseline.is_file() and candidate.is_dir():
            cand_file = candidate / baseline.name
            if not cand_file.is_file():
                raise ReportError(
                    f"Candidate directory {candidate} does not contain {baseline.name}"
                )
            b_obj = load_json_report(baseline)
            c_obj = load_json_report(cand_file)
            kind, pair_diffs = compare_report_objects(
                b_obj, c_obj, thresholds, str(baseline), str(cand_file)
            )
        else:
            base_file = baseline / candidate.name
            if not base_file.is_file():
                raise ReportError(
                    f"Baseline directory {baseline} does not contain {candidate.name}"
                )
            b_obj = load_json_report(base_file)
            c_obj = load_json_report(candidate)
            kind, pair_diffs = compare_report_objects(
                b_obj, c_obj, thresholds, str(base_file), str(candidate)
            )
        report_kinds.append(kind)
        diffs.extend(pair_diffs)

    regressions = [d for d in diffs if d.status == "REGRESSION"]
    warnings = [d for d in diffs if d.status == "WARN"]
    improved = [d for d in diffs if d.status == "IMPROVED"]
    passed = [d for d in diffs if d.status == "PASS"]
    info = [d for d in diffs if d.status == "INFO"]

    exit_code = EXIT_REGRESSION if regressions else EXIT_PASS
    status = "regression" if regressions else "pass"

    return {
        "schema_version": 1,
        "status": status,
        "exit_code": exit_code,
        "baseline": str(baseline),
        "candidate": str(candidate),
        "thresholds": {
            "max_frame_regression_pct": thresholds.max_frame_regression_pct,
            "max_continuity_regression_pct": thresholds.max_continuity_regression_pct,
        },
        "reports": report_kinds,
        "summary": {
            "total": len(diffs),
            "passed": len(passed),
            "improved": len(improved),
            "regressions": len(regressions),
            "warnings": len(warnings),
            "info": len(info),
        },
        "regressions": [asdict(d) for d in regressions],
        "warnings": [asdict(d) for d in warnings],
        "diffs": [asdict(d) for d in diffs],
    }


def _md_cell(text: str) -> str:
    return text.replace("|", "\\|").replace("\n", " ")


def render_markdown(result: dict[str, Any]) -> str:
    """Render a concise GitHub-Flavored Markdown diff table."""
    summary = result["summary"]
    thresholds = result["thresholds"]
    status_label = result["status"].upper()
    reports = ", ".join(f"`{r}`" for r in result["reports"]) or "none"

    lines = [
        "# Elnath QA Regression Diff",
        "",
        f"- Status: **{status_label}** (exit {result['exit_code']})",
        f"- Reports: {reports}",
        (
            f"- Thresholds: frame-time <= +{thresholds['max_frame_regression_pct']:.1f}%, "
            f"continuity <= +{thresholds['max_continuity_regression_pct']:.1f}%"
        ),
        (
            f"- Summary: {summary['passed']} passed, {summary['improved']} improved, "
            f"{summary['regressions']} regressions, {summary['warnings']} warnings, "
            f"{summary['info']} info"
        ),
        "",
        "| Report | Category | Metric | Baseline | Candidate | Delta | Status |",
        "|---|---|---|---|---|---|---|",
    ]
    for row in result["diffs"]:
        lines.append(
            "| "
            + " | ".join(
                _md_cell(str(row[col]))
                for col in ("report", "category", "metric", "baseline", "candidate", "delta", "status")
            )
            + " |"
        )

    if result["warnings"]:
        lines.extend(["", "## Warnings", ""])
        for warn in result["warnings"]:
            detail = warn["reason"] or f"{warn['metric']}: {warn['baseline']} vs {warn['candidate']}"
            lines.append(f"- **[{warn['report']}] {warn['category']}**: {detail}")

    if result["regressions"]:
        lines.extend(["", "## Regressions", ""])
        for reg in result["regressions"]:
            detail = reg["reason"] or f"{reg['metric']}: {reg['baseline']} -> {reg['candidate']}"
            lines.append(f"- **[{reg['report']}] {reg['category']}**: {detail}")

    return "\n".join(lines) + "\n"


def _write_line(stream: Any, text: str) -> None:
    encoding = getattr(stream, "encoding", None) or "utf-8"
    safe = text.encode(encoding, errors="backslashreplace").decode(encoding)
    stream.write(safe)
    if not safe.endswith("\n"):
        stream.write("\n")


def _write_json_out(path: Path, payload: dict[str, Any]) -> str | None:
    """Write JSON payload to disk, returning an error message on OSError."""
    try:
        path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    except OSError as exc:
        return f"Error writing --json-out {path}: {exc}"
    return None


def _validate_pct(value: float, name: str) -> float:
    if not math.isfinite(value) or value < 0.0:
        raise ReportError(f"{name} must be a finite number >= 0, got {value}")
    return value


def _emit_error(exc: Exception, json_mode: bool, json_out: Path | None) -> int:
    err_payload = {
        "schema_version": 1,
        "status": "error",
        "exit_code": EXIT_ERROR,
        "error": str(exc),
    }
    if json_out is not None:
        write_err = _write_json_out(json_out, err_payload)
        if write_err is not None:
            _write_line(sys.stderr, write_err)
    if json_mode:
        _write_line(sys.stdout, json.dumps(err_payload, indent=2))
    else:
        _write_line(sys.stderr, f"Error: {exc}")
    return EXIT_ERROR


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
        allow_abbrev=False,
    )
    parser.add_argument(
        "--baseline",
        required=True,
        type=Path,
        help="Baseline QA report JSON file or directory",
    )
    parser.add_argument(
        "--candidate",
        required=True,
        type=Path,
        help="Candidate QA report JSON file or directory",
    )
    parser.add_argument(
        "--max-frame-regression-pct",
        type=float,
        default=DEFAULT_MAX_FRAME_REGRESSION_PCT,
        help=(
            "Maximum allowed p50/p95 frame-time increase in percent "
            f"(default: {DEFAULT_MAX_FRAME_REGRESSION_PCT})"
        ),
    )
    parser.add_argument(
        "--max-continuity-regression-pct",
        type=float,
        default=DEFAULT_MAX_CONTINUITY_REGRESSION_PCT,
        help=(
            "Maximum allowed joint-continuity jump / seam increase in percent "
            f"(default: {DEFAULT_MAX_CONTINUITY_REGRESSION_PCT})"
        ),
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit JSON result to stdout instead of a Markdown table",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        help="Write full JSON comparison summary to this UTF-8 path",
    )

    args = parser.parse_args(argv)
    try:
        thresholds = Thresholds(
            max_frame_regression_pct=_validate_pct(
                args.max_frame_regression_pct, "--max-frame-regression-pct"
            ),
            max_continuity_regression_pct=_validate_pct(
                args.max_continuity_regression_pct, "--max-continuity-regression-pct"
            ),
        )
        result = compare_paths(args.baseline, args.candidate, thresholds)
    except Exception as exc:
        return _emit_error(exc, args.json, args.json_out)

    if args.json_out is not None:
        write_err = _write_json_out(args.json_out, result)
        if write_err is not None:
            _write_line(sys.stderr, write_err)
            return EXIT_ERROR

    if args.json:
        _write_line(sys.stdout, json.dumps(result, indent=2))
    else:
        _write_line(sys.stdout, render_markdown(result))

    return int(result["exit_code"])


if __name__ == "__main__":
    raise SystemExit(main())
