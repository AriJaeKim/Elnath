#!/usr/bin/env python3
"""Offline regression diff tool for Elnath QA JSON reports.

Pure Python standard library only. Compares baseline vs candidate outputs from:
  - `--qa-suite`   (`qa_report.json`, schema_version 2)
  - `--qa-holdout` (`qa_report.json`, mode "qa-holdout")
  - `--render-qa`  (`render_report.json`, mode "render-qa")
  - `--motion-qa`  (`motion_report.json`)

Exit codes:
  0  PASS (no regressions)
  1  REGRESSION (digest drift, frame-time regression, foot-slide / crossed-layer /
     scalp-exposure regression, or candidate QA failure)
  2  ERROR (invalid CLI arguments, missing files, malformed JSON, or schema mismatch)
"""

from __future__ import annotations

import argparse
from dataclasses import asdict, dataclass
import json
import math
import os
from pathlib import Path
import sys
from typing import Any

EXIT_PASS = 0
EXIT_REGRESSION = 1
EXIT_ERROR = 2

DEFAULT_MAX_FRAME_REGRESSION_PCT = 10.0
DEFAULT_MAX_FOOT_SLIDE_REGRESSION_PCT = 0.0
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

FOOT_SLIDE_SCALAR_KEYS = (
    "foot_slide_mm_per_m",
    "foot_slide_mm",
    "max_foot_slide_mm",
    "mean_foot_slide_mm_per_m",
    "worst_foot_slide_mm_per_m",
)

FOOT_SLIDE_CONTAINER_KEYS = ("foot_slide", "locomotion", "gait")

CONTINUITY_CLIPS = ("session", "idle_loop", "walk_loop", "run_loop")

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
    max_foot_slide_regression_pct: float = DEFAULT_MAX_FOOT_SLIDE_REGRESSION_PCT


@dataclass(frozen=True)
class MetricDiff:
    report: str
    category: str
    metric: str
    baseline: str
    candidate: str
    delta: str
    status: str  # PASS | IMPROVED | REGRESSION | INFO
    reason: str = ""


def _reject_json_constant(token: str) -> Any:
    raise ReportError(f"Non-standard JSON numeric constant {token!r} is not allowed")


def _is_number(value: Any) -> bool:
    return (
        isinstance(value, (int, float))
        and not isinstance(value, bool)
        and math.isfinite(value)
    )


def _as_number(value: Any, context: str) -> float:
    if not _is_number(value):
        raise ReportError(f"Expected finite number for {context}, got {type(value).__name__}")
    return float(value)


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
    except json.JSONDecodeError as exc:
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
        if "timing" in data:
            _as_list(data["timing"], f"{source}.timing")
        if "failures" in data:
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
    if base_val is not None:
        base_str = _as_str(base_val, f"baseline.{metric}")
        if not base_str:
            raise ReportError(f"Empty digest in baseline.{metric}")
    else:
        base_str = None

    if cand_val is not None:
        cand_str = _as_str(cand_val, f"candidate.{metric}")
        if not cand_str:
            raise ReportError(f"Empty digest in candidate.{metric}")
    else:
        cand_str = None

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
    base_txt = f"{base} {unit}".strip()
    cand_txt = f"{cand} {unit}".strip()
    diffs.append(
        MetricDiff(
            report=report,
            category=category,
            metric=metric,
            baseline=base_txt,
            candidate=cand_txt,
            delta=f"{sign}{delta}",
            status=status,
            reason=reason,
        )
    )


def _compare_optional_foot_slide(
    diffs: list[MetricDiff],
    report: str,
    base: dict[str, Any],
    cand: dict[str, Any],
    thresholds: Thresholds,
    prefix: str = "",
) -> None:
    """Compare explicit foot-slide metrics when present in baseline and candidate."""
    for key in FOOT_SLIDE_SCALAR_KEYS:
        if key in base or key in cand:
            if key not in base or key not in cand:
                diffs.append(
                    MetricDiff(
                        report=report,
                        category="foot_slide",
                        metric=f"{prefix}{key}",
                        baseline=str(base.get(key, "missing")),
                        candidate=str(cand.get(key, "missing")),
                        delta="MISSING",
                        status="REGRESSION" if key not in cand else "INFO",
                        reason=f"Candidate missing {prefix}{key}" if key not in cand else "",
                    )
                )
                continue
            if base[key] is None and cand[key] is None:
                continue
            if base[key] is None or cand[key] is None:
                diffs.append(
                    MetricDiff(
                        report=report,
                        category="foot_slide",
                        metric=f"{prefix}{key}",
                        baseline=str(base[key]),
                        candidate=str(cand[key]),
                        delta="NULL",
                        status="REGRESSION" if cand[key] is None else "INFO",
                        reason=f"Candidate {prefix}{key} became null" if cand[key] is None else "",
                    )
                )
                continue
            b_val = _as_number(base[key], f"baseline.{prefix}{key}")
            c_val = _as_number(cand[key], f"candidate.{prefix}{key}")
            unit = "mm/m" if "per_m" in key else "mm"
            _compare_lower_is_better(
                diffs,
                report,
                "foot_slide",
                f"{prefix}{key}",
                b_val,
                c_val,
                thresholds.max_foot_slide_regression_pct,
                unit=unit,
            )

    for container in FOOT_SLIDE_CONTAINER_KEYS:
        b_sub = base.get(container)
        c_sub = cand.get(container)
        if b_sub is None and c_sub is None:
            continue
        if isinstance(b_sub, dict) and isinstance(c_sub, dict):
            all_keys = sorted(set(b_sub) | set(c_sub))
            for sub_key in all_keys:
                if container != "foot_slide" and "slide" not in sub_key:
                    continue
                if sub_key not in b_sub or sub_key not in c_sub:
                    diffs.append(
                        MetricDiff(
                            report=report,
                            category="foot_slide",
                            metric=f"{prefix}{container}.{sub_key}",
                            baseline=str(b_sub.get(sub_key, "missing")),
                            candidate=str(c_sub.get(sub_key, "missing")),
                            delta="MISSING",
                            status="REGRESSION" if sub_key not in c_sub else "INFO",
                            reason=f"Candidate missing {container}.{sub_key}" if sub_key not in c_sub else "",
                        )
                    )
                    continue
                if b_sub[sub_key] is None or c_sub[sub_key] is None:
                    continue
                if _is_number(b_sub[sub_key]) or _is_number(c_sub[sub_key]):
                    b_val = _as_number(b_sub[sub_key], f"baseline.{container}.{sub_key}")
                    c_val = _as_number(c_sub[sub_key], f"candidate.{container}.{sub_key}")
                    unit = "mm/m" if "per_m" in sub_key else ("mm" if "mm" in sub_key else "")
                    _compare_lower_is_better(
                        diffs,
                        report,
                        "foot_slide",
                        f"{prefix}{container}.{sub_key}",
                        b_val,
                        c_val,
                        thresholds.max_foot_slide_regression_pct,
                        unit=unit,
                    )
        elif _is_number(b_sub) and _is_number(c_sub):
            _compare_lower_is_better(
                diffs,
                report,
                "foot_slide",
                f"{prefix}{container}",
                float(b_sub),
                float(c_sub),
                thresholds.max_foot_slide_regression_pct,
            )


def _compare_optional_crossed_layers(
    diffs: list[MetricDiff],
    report: str,
    base: dict[str, Any],
    cand: dict[str, Any],
) -> None:
    """Compare explicit top-level `crossed_layers` count if present."""
    if "crossed_layers" not in base and "crossed_layers" not in cand:
        return
    if "crossed_layers" not in base or "crossed_layers" not in cand:
        diffs.append(
            MetricDiff(
                report=report,
                category="crossed_layer",
                metric="crossed_layers",
                baseline=str(base.get("crossed_layers", "missing")),
                candidate=str(cand.get("crossed_layers", "missing")),
                delta="MISSING",
                status="REGRESSION" if "crossed_layers" not in cand else "INFO",
                reason="Candidate missing crossed_layers" if "crossed_layers" not in cand else "",
            )
        )
        return
    b_val = _as_int(base["crossed_layers"], "baseline.crossed_layers")
    c_val = _as_int(cand["crossed_layers"], "candidate.crossed_layers")
    _compare_int_lower_is_better(diffs, report, "crossed_layer", "crossed_layers", b_val, c_val)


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
        if b_scalp is None or c_scalp is None:
            diffs.append(
                MetricDiff(
                    report=report,
                    category="scalp_exposure",
                    metric=f"{label} scalp",
                    baseline="present" if b_scalp is not None else "null",
                    candidate="present" if c_scalp is not None else "null",
                    delta="CHANGED",
                    status="REGRESSION" if c_scalp is None else "INFO",
                    reason=f"{label} scalp measurement missing in candidate" if c_scalp is None else "",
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
    report = "qa-suite"
    diffs: list[MetricDiff] = []

    _compare_digest(diffs, report, "replay_digest", base.get("replay_digest"), cand.get("replay_digest"))

    for key in ("seed", "tick"):
        if key in base or key in cand:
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
        b_val = _as_int(b_scene.get(key), f"baseline.scene.{key}")
        c_val = _as_int(c_scene.get(key), f"candidate.scene.{key}")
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
    b_by_path = {_as_str(_as_dict(s, "baseline.shot").get("path"), "baseline.shot.path"): s for s in b_shots}
    c_by_path = {_as_str(_as_dict(s, "candidate.shot").get("path"), "candidate.shot.path"): s for s in c_shots}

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

    _compare_optional_foot_slide(diffs, report, base, cand, thresholds)
    _compare_optional_crossed_layers(diffs, report, base, cand)
    return diffs


def compare_qa_holdout(
    base: dict[str, Any],
    cand: dict[str, Any],
    thresholds: Thresholds,
) -> list[MetricDiff]:
    """Compare `--qa-holdout` (`qa_report.json` with mode `qa-holdout`) reports."""
    report = "qa-holdout"
    diffs: list[MetricDiff] = []

    _compare_digest(diffs, report, "replay_digest", base.get("replay_digest"), cand.get("replay_digest"))

    for key in ("seed", "tick"):
        if key in base or key in cand:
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
        b_passed = _as_bool(b_split.get("passed"), f"baseline.{split_name}.passed")
        c_passed = _as_bool(c_split.get("passed"), f"candidate.{split_name}.passed")
        if not c_passed:
            status = "REGRESSION"
            reason = f"{split_name} split failed in candidate"
        elif not b_passed and c_passed:
            status = "IMPROVED"
            reason = ""
        else:
            status = "PASS"
            reason = ""
        diffs.append(
            MetricDiff(
                report=report,
                category="quality",
                metric=f"{split_name}.passed",
                baseline=str(b_passed).lower(),
                candidate=str(c_passed).lower(),
                delta="MATCH" if b_passed == c_passed else f"{b_passed}->{c_passed}",
                status=status,
                reason=reason,
            )
        )

        b_shots = {
            _as_int(_as_dict(s, f"baseline.{split_name}.shot").get("yaw_deg"), "yaw_deg"): s
            for s in _as_list(b_split.get("shots", []), f"baseline.{split_name}.shots")
        }
        c_shots = {
            _as_int(_as_dict(s, f"candidate.{split_name}.shot").get("yaw_deg"), "yaw_deg"): s
            for s in _as_list(c_split.get("shots", []), f"candidate.{split_name}.shots")
        }
        for yaw in sorted(set(b_shots) | set(c_shots)):
            label = f"{split_name} yaw {yaw:+d}"
            if yaw not in c_shots:
                diffs.append(
                    MetricDiff(
                        report=report,
                        category="scalp_exposure",
                        metric=label,
                        baseline="present",
                        candidate="missing",
                        delta="MISSING",
                        status="REGRESSION",
                        reason=f"Candidate missing shot {label}",
                    )
                )
                continue
            if yaw not in b_shots:
                continue
            bs = b_shots[yaw]
            cs = c_shots[yaw]
            b_errs = [_as_str(e, "error") for e in _as_list(bs.get("errors", []), "baseline.errors")]
            c_errs = [_as_str(e, "error") for e in _as_list(cs.get("errors", []), "candidate.errors")]
            b_patch = _as_int(bs["crown_patch_px"], "crown_patch_px") if "crown_patch_px" in bs else None
            c_patch = _as_int(cs["crown_patch_px"], "crown_patch_px") if "crown_patch_px" in cs else None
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

    _compare_optional_foot_slide(diffs, report, base, cand, thresholds)
    _compare_optional_crossed_layers(diffs, report, base, cand)
    return diffs


def _timing_key(entry: dict[str, Any], index: int) -> tuple[str, str, str, str]:
    time_s = str(entry.get("time", f"idx{index}"))
    weather_s = str(entry.get("weather", ""))
    case_s = str(entry.get("case", ""))
    passes_s = str(entry.get("passes", ""))
    return (time_s, weather_s, case_s, passes_s)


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

    b_failures = [_as_str(f, "baseline.failure") for f in _as_list(base.get("failures", []), "baseline.failures")]
    c_failures = [_as_str(f, "candidate.failure") for f in _as_list(cand.get("failures", []), "candidate.failures")]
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

    optimized = bool(cand.get("optimized", False))
    target_p95_ms = (
        _as_number(cand["target_p95_ms"], "candidate.target_p95_ms")
        if cand.get("target_p95_ms") is not None
        else None
    )

    b_timing_list = _as_list(base.get("timing", []), "baseline.timing")
    c_timing_list = _as_list(cand.get("timing", []), "candidate.timing")
    b_timing = {_timing_key(_as_dict(e, "baseline.timing[]"), i): e for i, e in enumerate(b_timing_list)}
    c_timing = {_timing_key(_as_dict(e, "candidate.timing[]"), i): e for i, e in enumerate(c_timing_list)}

    for key in sorted(b_timing):
        label = _timing_label(key)
        if key not in c_timing:
            diffs.append(
                MetricDiff(
                    report=report,
                    category="frame_time",
                    metric=label,
                    baseline="present",
                    candidate="missing",
                    delta="MISSING",
                    status="REGRESSION",
                    reason=f"Candidate missing timing case {label}",
                )
            )
            continue
        be = b_timing[key]
        ce = c_timing[key]
        for field in ("p50_ms", "p95_ms"):
            if field not in be and field not in ce:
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

    # Prepass holes check.
    b_holes = {
        (str(e.get("body")), str(e.get("blink")), str(e.get("view"))): _as_dict(e, "baseline.holes[]")
        for e in _as_list(base.get("holes", []), "baseline.holes")
    }
    c_holes = {
        (str(e.get("body")), str(e.get("blink")), str(e.get("view"))): _as_dict(e, "candidate.holes[]")
        for e in _as_list(cand.get("holes", []), "candidate.holes")
    }
    matched_holes = sorted(set(b_holes) & set(c_holes))
    hole_changes = 0
    for key in matched_holes:
        b_px = _as_int(b_holes[key].get("holes_px", 0), "baseline.holes.holes_px")
        c_px = _as_int(c_holes[key].get("holes_px", 0), "candidate.holes.holes_px")
        if b_px != c_px:
            hole_changes += 1
            _compare_int_lower_is_better(
                diffs,
                report,
                "prepass_holes",
                f"holes {'/'.join(key)}",
                b_px,
                c_px,
                unit="px",
            )
    if matched_holes and hole_changes == 0:
        max_px = max(_as_int(c_holes[k].get("holes_px", 0), "holes_px") for k in matched_holes)
        diffs.append(
            MetricDiff(
                report=report,
                category="prepass_holes",
                metric=f"holes ({len(matched_holes)} cases)",
                baseline=f"max {max_px} px",
                candidate=f"max {max_px} px",
                delta="0",
                status="PASS",
            )
        )

    # Soft-tissue prepass / GPU-vs-CPU fit check.
    b_soft = {
        (str(e.get("view")), str(e.get("against"))): _as_dict(e, "baseline.soft_tissue[]")
        for e in _as_list(base.get("soft_tissue", []), "baseline.soft_tissue")
    }
    c_soft = {
        (str(e.get("view")), str(e.get("against"))): _as_dict(e, "candidate.soft_tissue[]")
        for e in _as_list(cand.get("soft_tissue", []), "candidate.soft_tissue")
    }
    for key in sorted(set(b_soft) & set(c_soft)):
        b_px = _as_int(b_soft[key].get("holes_px", 0), "baseline.soft_tissue.holes_px")
        c_px = _as_int(c_soft[key].get("holes_px", 0), "candidate.soft_tissue.holes_px")
        if b_px != c_px:
            _compare_int_lower_is_better(
                diffs,
                report,
                "prepass_holes",
                f"soft_tissue {'/'.join(key)}",
                b_px,
                c_px,
                unit="px",
            )

    # Scene prepass visible_px check.
    max_scene_px = _as_int(cand.get("max_scene_px", 20), "candidate.max_scene_px")
    b_scenes = {
        (str(e.get("heading")), str(e.get("passes"))): _as_dict(e, "baseline.scenes[]")
        for e in _as_list(base.get("scenes", []), "baseline.scenes")
    }
    c_scenes = {
        (str(e.get("heading")), str(e.get("passes"))): _as_dict(e, "candidate.scenes[]")
        for e in _as_list(cand.get("scenes", []), "candidate.scenes")
    }
    for key in sorted(set(b_scenes) & set(c_scenes)):
        b_px = _as_int(b_scenes[key].get("visible_px", 0), "baseline.scenes.visible_px")
        c_px = _as_int(c_scenes[key].get("visible_px", 0), "candidate.scenes.visible_px")
        if c_px > max_scene_px and c_px > b_px:
            diffs.append(
                MetricDiff(
                    report=report,
                    category="prepass_holes",
                    metric=f"scene {key[0]} {key[1]} visible_px",
                    baseline=f"{b_px} px",
                    candidate=f"{c_px} px",
                    delta=f"+{c_px - b_px} px",
                    status="REGRESSION",
                    reason=f"scene {key[0]} {key[1]} visible_px {c_px} > limit {max_scene_px}",
                )
            )
        elif c_px < b_px:
            diffs.append(
                MetricDiff(
                    report=report,
                    category="prepass_holes",
                    metric=f"scene {key[0]} {key[1]} visible_px",
                    baseline=f"{b_px} px",
                    candidate=f"{c_px} px",
                    delta=f"{c_px - b_px} px",
                    status="IMPROVED",
                )
            )

    # Shading quality checks (body_shade & face_shade).
    b_body_shade = base.get("body_shade")
    c_body_shade = cand.get("body_shade")
    if isinstance(b_body_shade, dict) and isinstance(c_body_shade, dict):
        min_drop = _as_number(cand.get("min_shade_drop_pct", 35.0), "candidate.min_shade_drop_pct")
        b_drop = _as_number(b_body_shade.get("drop_pct"), "baseline.body_shade.drop_pct")
        c_drop = _as_number(c_body_shade.get("drop_pct"), "candidate.body_shade.drop_pct")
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

    b_face_shade = _as_list(base.get("face_shade", []), "baseline.face_shade")
    c_face_shade = _as_list(cand.get("face_shade", []), "candidate.face_shade")
    if b_face_shade and c_face_shade:
        max_face_step = _as_number(cand.get("max_face_step", 0.5), "candidate.max_face_step")
        b_step = max(
            _as_number(_as_dict(s, "baseline.face_shade[]").get("max_step"), "max_step")
            for s in b_face_shade
        )
        c_step = max(
            _as_number(_as_dict(s, "candidate.face_shade[]").get("max_step"), "max_step")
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

    _compare_optional_foot_slide(diffs, report, base, cand, thresholds)
    _compare_optional_crossed_layers(diffs, report, base, cand)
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
    b_invalid = 0
    c_invalid = 0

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
            if b_sd.get("invalid"):
                b_invalid += 1
            if "max_length_error_mm" in b_sd and b_sd["max_length_error_mm"] is not None:
                val = _as_number(b_sd["max_length_error_mm"], f"baseline.samples[{idx}].solver.max_length_error_mm")
                b_max_err = val if b_max_err is None else max(b_max_err, val)
        if c_solver is not None:
            c_sd = _as_dict(c_solver, f"candidate.samples[{idx}].solver")
            if c_sd.get("invalid"):
                c_invalid += 1
            if "max_length_error_mm" in c_sd and c_sd["max_length_error_mm"] is not None:
                val = _as_number(c_sd["max_length_error_mm"], f"candidate.samples[{idx}].solver.max_length_error_mm")
                c_max_err = val if c_max_err is None else max(c_max_err, val)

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

    if c_invalid > 0 or b_invalid > 0:
        _compare_int_lower_is_better(
            diffs, report, "spring_solver", "solver.invalid_samples", b_invalid, c_invalid
        )

    if b_max_err is not None and c_max_err is not None:
        if c_max_err > MAX_SPRING_LENGTH_ERROR_MM:
            diffs.append(
                MetricDiff(
                    report=report,
                    category="spring_solver",
                    metric="solver.max_length_error_mm",
                    baseline=_fmt_float(b_max_err, "mm"),
                    candidate=_fmt_float(c_max_err, "mm"),
                    delta=_fmt_pct(_pct_delta(b_max_err, c_max_err)),
                    status="REGRESSION",
                    reason=(
                        f"Spring length error {c_max_err:.4f} mm exceeds "
                        f"{MAX_SPRING_LENGTH_ERROR_MM} mm limit"
                    ),
                )
            )
        elif c_max_err < b_max_err - FLOAT_EPS:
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
    b_pass = base.get("joint_continuity_pass")
    c_pass = cand.get("joint_continuity_pass")
    if b_pass is not None or c_pass is not None:
        if c_pass is False:
            status = "REGRESSION"
            reason = "joint_continuity_pass failed in candidate"
        elif b_pass is False and c_pass is True:
            status = "IMPROVED"
            reason = ""
        else:
            status = "PASS"
            reason = ""
        diffs.append(
            MetricDiff(
                report=report,
                category="foot_slide",
                metric="joint_continuity_pass",
                baseline=str(b_pass).lower() if b_pass is not None else "null",
                candidate=str(c_pass).lower() if c_pass is not None else "null",
                delta="MATCH" if b_pass == c_pass else f"{b_pass}->{c_pass}",
                status=status,
                reason=reason,
            )
        )

    b_jc = base.get("joint_continuity")
    c_jc = cand.get("joint_continuity")
    if b_jc is None or c_jc is None:
        return
    b_jc_d = _as_dict(b_jc, "baseline.joint_continuity")
    c_jc_d = _as_dict(c_jc, "candidate.joint_continuity")

    for clip in CONTINUITY_CLIPS:
        bc = b_jc_d.get(clip)
        cc = c_jc_d.get(clip)
        if bc is None and cc is None:
            continue
        if bc is not None and cc is None:
            diffs.append(
                MetricDiff(
                    report=report,
                    category="foot_slide",
                    metric=f"continuity.{clip}",
                    baseline="measured",
                    candidate="null",
                    delta="MISSING",
                    status="REGRESSION",
                    reason=f"continuity.{clip} unmeasured in candidate",
                )
            )
            continue
        if bc is None:
            continue
        bc_d = _as_dict(bc, f"baseline.joint_continuity.{clip}")
        cc_d = _as_dict(cc, f"candidate.joint_continuity.{clip}")
        c_clip_pass = _as_bool(cc_d.get("passed", True), f"candidate.joint_continuity.{clip}.passed")
        b_clip_pass = _as_bool(bc_d.get("passed", True), f"baseline.joint_continuity.{clip}.passed")
        if not c_clip_pass:
            errs = [_as_str(e, "error") for e in _as_list(cc_d.get("errors", []), "errors")]
            diffs.append(
                MetricDiff(
                    report=report,
                    category="foot_slide",
                    metric=f"continuity.{clip}.passed",
                    baseline=str(b_clip_pass).lower(),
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
            if bg is None or cg is None:
                continue
            b_radps = _as_number(_as_dict(bg, f"baseline.{clip}.{group}").get("radps"), "radps")
            c_radps = _as_number(_as_dict(cg, f"candidate.{clip}.{group}").get("radps"), "radps")
            _compare_lower_is_better(
                diffs,
                report,
                "foot_slide",
                f"continuity.{clip}.{group}_jump",
                b_radps,
                c_radps,
                thresholds.max_foot_slide_regression_pct,
                unit="rad/s",
            )

        b_seam = bc_d.get("seam_step_deg")
        c_seam = cc_d.get("seam_step_deg")
        if b_seam is not None and c_seam is not None:
            _compare_lower_is_better(
                diffs,
                report,
                "foot_slide",
                f"continuity.{clip}.seam_step_deg",
                _as_number(b_seam, "baseline.seam_step_deg"),
                _as_number(c_seam, "candidate.seam_step_deg"),
                thresholds.max_foot_slide_regression_pct,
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
    if isinstance(b_st, dict) and isinstance(c_st, dict):
        b_layers = b_st.get("layers")
        c_layers = c_st.get("layers")
        if b_layers is not None and c_layers is not None:
            bl = _as_dict(b_layers, "baseline.soft_tissue.layers")
            cl = _as_dict(c_layers, "candidate.soft_tissue.layers")
            b_crossed = _as_int(bl.get("crossed", 0), "baseline.soft_tissue.layers.crossed")
            c_crossed = _as_int(cl.get("crossed", 0), "candidate.soft_tissue.layers.crossed")
            _compare_int_lower_is_better(
                diffs,
                report,
                "crossed_layer",
                "soft_tissue.layers.crossed",
                b_crossed,
                c_crossed,
            )
            if "least_open_share" in bl and "least_open_share" in cl:
                b_open = _as_number(bl["least_open_share"], "baseline.soft_tissue.layers.least_open_share")
                c_open = _as_number(cl["least_open_share"], "candidate.soft_tissue.layers.least_open_share")
                delta = c_open - b_open
                if c_open <= 0.0 < b_open or delta < -MAX_OPEN_SHARE_REGRESSION:
                    status = "REGRESSION"
                    reason = f"soft_tissue.layers.least_open_share dropped ({b_open:.4f} -> {c_open:.4f})"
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

    # 2. regional.cloth (cloth::Stats)
    b_reg = base.get("regional")
    c_reg = cand.get("regional")
    if isinstance(b_reg, dict) and isinstance(c_reg, dict):
        b_cloth = b_reg.get("cloth")
        c_cloth = c_reg.get("cloth")
        if isinstance(b_cloth, dict) and isinstance(c_cloth, dict):
            for gap_key in ("min_layer_gap_mm", "min_cloth_body_gap_mm"):
                b_gap = b_cloth.get(gap_key)
                c_gap = c_cloth.get(gap_key)
                if b_gap is None or c_gap is None:
                    continue
                bg = _as_number(b_gap, f"baseline.regional.cloth.{gap_key}")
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
        if b_reg.get("unverified_sweeps") is not None and c_reg.get("unverified_sweeps") is not None:
            b_unv = _as_int(b_reg["unverified_sweeps"], "baseline.regional.unverified_sweeps")
            c_unv = _as_int(c_reg["unverified_sweeps"], "candidate.regional.unverified_sweeps")
            if b_unv != c_unv or c_unv > 0:
                _compare_int_lower_is_better(
                    diffs, report, "crossed_layer", "regional.unverified_sweeps", b_unv, c_unv
                )

    _compare_optional_crossed_layers(diffs, report, base, cand)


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

    if base.get("skipped_ticks") is not None and cand.get("skipped_ticks") is not None:
        b_skip = _as_int(base["skipped_ticks"], "baseline.skipped_ticks")
        c_skip = _as_int(cand["skipped_ticks"], "candidate.skipped_ticks")
        if b_skip != c_skip or c_skip > 0:
            _compare_int_lower_is_better(diffs, report, "replay_digest", "skipped_ticks", b_skip, c_skip)

    _compare_motion_continuity(diffs, report, base, cand, thresholds)
    _compare_optional_foot_slide(diffs, report, base, cand, thresholds)
    _compare_motion_layers(diffs, report, base, cand)

    # Turntable tune/holdout verdicts and scalp exposure per angle.
    for key in ("tune_pass", "holdout_pass"):
        if key in base or key in cand:
            bv = base.get(key)
            cv = cand.get(key)
            if cv is False:
                status = "REGRESSION"
                reason = f"motion-qa {key} failed in candidate"
            elif bv is False and cv is True:
                status = "IMPROVED"
                reason = ""
            else:
                status = "PASS"
                reason = ""
            diffs.append(
                MetricDiff(
                    report=report,
                    category="scalp_exposure",
                    metric=key,
                    baseline=str(bv).lower() if bv is not None else "null",
                    candidate=str(cv).lower() if cv is not None else "null",
                    delta="MATCH" if bv == cv else f"{bv}->{cv}",
                    status=status,
                    reason=reason,
                )
            )

    b_angles = {
        (
            str(_as_dict(a, "baseline.angles[]").get("split", "")),
            _as_int(a.get("yaw_deg"), "baseline.angles[].yaw_deg"),
        ): a
        for a in _as_list(base.get("angles", []), "baseline.angles")
    }
    c_angles = {
        (
            str(_as_dict(a, "candidate.angles[]").get("split", "")),
            _as_int(a.get("yaw_deg"), "candidate.angles[].yaw_deg"),
        ): a
        for a in _as_list(cand.get("angles", []), "candidate.angles")
    }
    for key in sorted(set(b_angles) | set(c_angles)):
        split, yaw = key
        label = f"{split} yaw {yaw:+d}".strip()
        if key not in c_angles:
            diffs.append(
                MetricDiff(
                    report=report,
                    category="scalp_exposure",
                    metric=label,
                    baseline="present",
                    candidate="missing",
                    delta="MISSING",
                    status="REGRESSION",
                    reason=f"Candidate missing angle {label}",
                )
            )
            continue
        if key not in b_angles:
            continue
        ba = b_angles[key]
        ca = c_angles[key]
        b_errs = [_as_str(e, "error") for e in _as_list(ba.get("errors", []), "baseline.angles[].errors")]
        c_errs = [_as_str(e, "error") for e in _as_list(ca.get("errors", []), "candidate.angles[].errors")]
        _compare_scalp_entry(diffs, report, label, ba.get("scalp"), ca.get("scalp"), b_errs, c_errs)

        c_framing = ca.get("framing")
        if isinstance(c_framing, dict) and c_framing.get("passed") is False:
            diffs.append(
                MetricDiff(
                    report=report,
                    category="quality",
                    metric=f"{label} framing",
                    baseline=str(ba.get("framing", {}).get("passed", "unknown")).lower(),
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
                    rel = f"{entry.name}/{sub.name}"
                    found[rel] = Path(sub.path)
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
                diffs.append(
                    MetricDiff(
                        report=rel,
                        category="missing_report",
                        metric=rel,
                        baseline="present",
                        candidate="missing",
                        delta="MISSING",
                        status="REGRESSION",
                        reason=f"Candidate directory missing report {rel}",
                    )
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
        # Mixed file vs directory: match by file basename inside the directory.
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
            "max_foot_slide_regression_pct": thresholds.max_foot_slide_regression_pct,
        },
        "reports": report_kinds,
        "summary": {
            "total": len(diffs),
            "passed": len(passed),
            "improved": len(improved),
            "regressions": len(regressions),
            "info": len(info),
        },
        "regressions": [asdict(d) for d in regressions],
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
            f"foot-slide <= +{thresholds['max_foot_slide_regression_pct']:.1f}%"
        ),
        (
            f"- Summary: {summary['passed']} passed, {summary['improved']} improved, "
            f"{summary['regressions']} regressions, {summary['info']} info"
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


def _validate_pct(value: float, name: str) -> float:
    if not math.isfinite(value) or value < 0.0:
        raise ReportError(f"{name} must be a finite number >= 0, got {value}")
    return value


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
        help=f"Maximum allowed p50/p95 frame-time increase in percent (default: {DEFAULT_MAX_FRAME_REGRESSION_PCT})",
    )
    parser.add_argument(
        "--max-foot-slide-regression-pct",
        type=float,
        default=DEFAULT_MAX_FOOT_SLIDE_REGRESSION_PCT,
        help=(
            "Maximum allowed foot-slide / joint-continuity jump increase in percent "
            f"(default: {DEFAULT_MAX_FOOT_SLIDE_REGRESSION_PCT})"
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
            max_foot_slide_regression_pct=_validate_pct(
                args.max_foot_slide_regression_pct, "--max-foot-slide-regression-pct"
            ),
        )
        result = compare_paths(args.baseline, args.candidate, thresholds)
    except ReportError as exc:
        err_payload = {
            "schema_version": 1,
            "status": "error",
            "exit_code": EXIT_ERROR,
            "error": str(exc),
        }
        if args.json_out is not None:
            args.json_out.write_text(json.dumps(err_payload, indent=2) + "\n", encoding="utf-8")
        if args.json:
            _write_line(sys.stdout, json.dumps(err_payload, indent=2))
        else:
            _write_line(sys.stderr, f"Error: {exc}")
        return EXIT_ERROR

    if args.json_out is not None:
        try:
            args.json_out.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
        except OSError as exc:
            _write_line(sys.stderr, f"Error writing --json-out {args.json_out}: {exc}")
            return EXIT_ERROR

    if args.json:
        _write_line(sys.stdout, json.dumps(result, indent=2))
    else:
        _write_line(sys.stdout, render_markdown(result))

    return int(result["exit_code"])


if __name__ == "__main__":
    raise SystemExit(main())
