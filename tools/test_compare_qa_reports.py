"""Unit tests for tools/compare_qa_reports.py."""

from __future__ import annotations

import copy
import io
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import compare_qa_reports as cqr

DIGEST_A = "a" * 64
DIGEST_B = "b" * 64
DIGEST_C = "c" * 64


def make_qa_suite_report() -> dict:
    return {
        "schema_version": 2,
        "seed": 42,
        "replay_digest": DIGEST_A,
        "tick": 180,
        "world_clock": {"time_of_day": "Midday", "weather": "Clear"},
        "avatar_path": "assets/avatars/yura.vrm",
        "scene": {
            "gaze_rigs": 1,
            "spring_roots": 23,
            "active_animation_players": 1,
            "face_materials": 1,
            "hair_materials": 2,
            "eye_materials": 1,
            "outline_materials": 15,
            "visible_outlines": 0,
            "render_style": "hybrid",
            "gpu_grass_blades": 4096,
        },
        "shots": [
            {
                "path": "elnath-qa-Midday-Clear-front.png",
                "view": "front",
                "time": "Midday",
                "weather": "Clear",
                "mean_luminance": 124.5,
                "luminance_variance": 42.0,
            },
            {
                "path": "elnath-qa-Night-Rain-facade.png",
                "view": "facade",
                "time": "Night",
                "weather": "Rain",
                "mean_luminance": 48.2,
                "luminance_variance": 19.4,
            },
        ],
    }


def make_qa_holdout_report() -> dict:
    return {
        "schema_version": 1,
        "mode": "qa-holdout",
        "seed": 42,
        "tick": 180,
        "replay_digest": DIGEST_A,
        "tune": {
            "passed": True,
            "min_ratio_pct": 75,
            "min_mirror_dice_pct": 55,
            "shots": [
                {
                    "yaw_deg": -60,
                    "path": "tune-yaw-60.png",
                    "area_px": 50000,
                    "width_px": 200,
                    "median_width_px": 180,
                    "height_px": 600,
                    "second_island_px": 0,
                    "crown_px": 400,
                    "crown_patch_px": 0,
                    "scalp": {
                        "visible_vertices": 120,
                        "exposed_vertices": 0,
                        "ratio": 1.0,
                        "passed": True,
                    },
                    "errors": [],
                }
            ],
            "pairs": [
                {
                    "abs_yaw_deg": 60,
                    "area_ratio_pct": 98,
                    "median_width_ratio_pct": 97,
                    "height_ratio_pct": 99,
                    "mirror_dice_pct": 91,
                    "passed": True,
                }
            ],
        },
        "holdout": {
            "passed": True,
            "min_ratio_pct": 80,
            "min_mirror_dice_pct": 55,
            "shots": [
                {
                    "yaw_deg": -45,
                    "path": "holdout-yaw-45.png",
                    "area_px": 51000,
                    "width_px": 204,
                    "median_width_px": 182,
                    "height_px": 600,
                    "second_island_px": 0,
                    "crown_px": 410,
                    "crown_patch_px": 0,
                    "scalp": {
                        "visible_vertices": 120,
                        "exposed_vertices": 0,
                        "ratio": 1.0,
                        "passed": True,
                    },
                    "errors": [],
                }
            ],
            "pairs": [
                {
                    "abs_yaw_deg": 45,
                    "area_ratio_pct": 99,
                    "median_width_ratio_pct": 98,
                    "height_ratio_pct": 100,
                    "mirror_dice_pct": 93,
                    "passed": True,
                }
            ],
        },
    }


def make_render_qa_report() -> dict:
    return {
        "schema_version": 1,
        "mode": "render-qa",
        "size": [1920, 1080],
        "part": None,
        "optimized": True,
        "avatar_sha256": "0" * 64,
        "backend": "Vulkan",
        "adapter": "NVIDIA GeForce RTX 2080 Ti",
        "driver_info": "560.0",
        "tick": 180,
        "target_p95_ms": 16.6,
        "min_shade_drop_pct": 35.0,
        "max_face_step": 0.5,
        "avatar_px_per_tie": 1000,
        "max_scene_px": 20,
        "timing": [
            {
                "time": "Midday",
                "weather": "Clear",
                "case": "full",
                "passes": "prepass",
                "added_p95_ms": 1.1,
                "frames": 300,
                "p50_ms": 8.0,
                "p95_ms": 10.0,
                "max_ms": 12.0,
                "pass_p50_ms": {"main_pass": 5.2},
                "drawn_p50": {"visible_meshes": 120.0},
                "cpu": {"extract": {"p50_ms": 0.3, "p95_ms": 0.5}},
                "soft_tissue": None,
            },
            {
                "time": "Night",
                "weather": "Rain",
                "case": "full",
                "passes": "prepass",
                "added_p95_ms": 1.4,
                "frames": 300,
                "p50_ms": 9.5,
                "p95_ms": 12.0,
                "max_ms": 14.0,
                "pass_p50_ms": {"main_pass": 6.1},
                "drawn_p50": {"visible_meshes": 120.0},
                "cpu": {"extract": {"p50_ms": 0.3, "p95_ms": 0.5}},
                "soft_tissue": None,
            },
        ],
        "scenes": [
            {
                "heading": 0,
                "passes": "prepass",
                "visible_px": 2,
                "differing_px": 4,
                "max_channel_delta": 3,
                "control_differing_px": 0,
                "control_visible_px": 0,
                "reshoots": 0,
            }
        ],
        "holes": [
            {
                "body": "neutral",
                "blink": 0.0,
                "view": "Face",
                "avatar_px": 80000,
                "holes_px": 0,
                "differing_px": 0,
                "control_differing_px": 0,
                "reshoots": 0,
            }
        ],
        "soft_tissue": [
            {
                "view": "Face",
                "against": "prepass",
                "avatar_px": 80000,
                "holes_px": 0,
                "differing_px": 0,
                "visible_px": 0,
                "max_channel_delta": 0,
                "moved_px": 1200,
                "control_differing_px": 0,
                "reshoots": 0,
            }
        ],
        "pose_effect_px": {"blink": 640},
        "body_shade": {
            "sun_mean": 0.8,
            "shade_mean": 0.4,
            "drop_pct": 50.0,
            "sun_exposure": 0.99,
        },
        "face_shade": [
            {
                "stop": 0,
                "view": "Face",
                "position_m": [0.0, 0.0, 0.0],
                "mean_shade": 0.01,
                "max_step": 0.12,
                "face_px": 4000,
            }
        ],
        "look": {"pan_sparkle_pct": 0.01, "wall_foot_beyond_open_pct": 12.0},
        "failures": [],
    }


def make_motion_qa_report() -> dict:
    return {
        "schema_version": 1,
        "build_sha": "94645d39",
        "build_dirty": False,
        "expected_inventory": None,
        "avatar_sha256": "1" * 64,
        "secondary": "xpbd",
        "seed": 42,
        "backend": "Vulkan",
        "adapter": "NVIDIA GeForce RTX 2080 Ti",
        "driver": "NVIDIA",
        "driver_info": "560.0",
        "clock": "manual",
        "render_hz": 60,
        "warmup_ticks": 120,
        "skipped_ticks": 0,
        "inventory": {"chains": 23, "colliders": 20, "collider_groups": 7},
        "failure": None,
        "png_sha256": {"0": "2" * 64, "329": "3" * 64, "492": "4" * 64},
        "atlas_digest": DIGEST_A,
        "tick": 1320,
        "regional": {
            "table_sha256": "5" * 64,
            "manifest_sha256": "6" * 64,
            "unverified_sweeps": 0,
            "cloth": {
                "steps": 1200,
                "min_cloth_body_gap_mm": 2.4,
                "body_hits": 0,
                "self_hits": 0,
                "layer_hits": 0,
                "min_layer_gap_mm": 1.5,
                "asleep": False,
            },
        },
        "regional_contacts": True,
        "uncovered": [],
        "joint_continuity": {
            "session": {
                "frames": 1200,
                "joints": 20,
                "looped": False,
                "max_jump_radps": {"body": 12.0, "legs": 20.0},
                "peak_speed": {"joint": "left_shin", "frame": 10, "radps": 9.0},
                "peak_jump": {
                    "body": {"joint": "chest", "frame": 12, "radps": 8.4},
                    "legs": {"joint": "left_foot", "frame": 25, "radps": 11.3},
                },
                "seam_step_deg": None,
                "errors": [],
                "passed": True,
            },
            "idle_loop": {
                "frames": 192,
                "joints": 20,
                "looped": True,
                "max_jump_radps": {"body": 1.0, "legs": 1.0},
                "peak_speed": {"joint": "spine", "frame": 4, "radps": 0.4},
                "peak_jump": {
                    "body": {"joint": "spine", "frame": 4, "radps": 0.3},
                    "legs": {"joint": "left_foot", "frame": 8, "radps": 0.2},
                },
                "seam_step_deg": 0.15,
                "errors": [],
                "passed": True,
            },
            "walk_loop": None,
            "run_loop": None,
        },
        "joint_continuity_pass": True,
        "regressions_fail_run": True,
        "soft_tissue": {
            "bound_regions": 9,
            "layers": {
                "pairs": 12,
                "crossed": 0,
                "least_open_share": 0.82,
            },
        },
        "tune_angles_deg": [-60, -30, 30, 60],
        "holdout_angles_deg": [-45, 45],
        "tune_pass": True,
        "holdout_pass": True,
        "min_scalp_coverage": 0.98,
        "angles": [
            {
                "yaw_deg": -60,
                "split": "tune",
                "png": "motion-tune-yaw-60.png",
                "png_sha256": "7" * 64,
                "framing": {
                    "ndc_min": [-0.4, -0.9],
                    "ndc_max": [0.4, 0.9],
                    "camera_yaw_deg": -60.0,
                    "passed": True,
                },
                "scalp": {
                    "visible_vertices": 200,
                    "exposed_vertices": 0,
                    "ratio": 1.0,
                    "passed": True,
                },
                "errors": [],
            },
            {
                "yaw_deg": -45,
                "split": "holdout",
                "png": "motion-holdout-yaw-45.png",
                "png_sha256": "8" * 64,
                "framing": {
                    "ndc_min": [-0.4, -0.9],
                    "ndc_max": [0.4, 0.9],
                    "camera_yaw_deg": -45.0,
                    "passed": True,
                },
                "scalp": {
                    "visible_vertices": 200,
                    "exposed_vertices": 0,
                    "ratio": 1.0,
                    "passed": True,
                },
                "errors": [],
            },
        ],
        "samples": [
            {
                "tick": 121,
                "sample_id": 0,
                "time_s": 0.0,
                "replay_digest": DIGEST_A,
                "wind_mps": [0.0, 0.0, 0.0],
                "solver": {"max_length_error_mm": 0.05, "invalid": False},
                "joints_m": [[[0.0, 1.0, 0.0]]],
            },
            {
                "tick": 122,
                "sample_id": 1,
                "time_s": 1.0 / 60.0,
                "replay_digest": DIGEST_B,
                "wind_mps": [0.0, 0.0, 0.0],
                "solver": {"max_length_error_mm": 0.06, "invalid": False},
                "joints_m": [[[0.0, 1.0, 0.0]]],
            },
        ],
    }


def write_json(path: Path, payload: dict) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(payload, indent=2), encoding="utf-8")
    return path


def run_cli(argv: list[str]) -> tuple[int, str, str]:
    stdout = io.StringIO()
    stderr = io.StringIO()
    with patch("sys.stdout", stdout), patch("sys.stderr", stderr):
        code = cqr.main(argv)
    return code, stdout.getvalue(), stderr.getvalue()


class CompareQaReportsTests(unittest.TestCase):
    def test_identical_reports_pass_all_schemas_and_directory_mode(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name, payload in (
                ("qa_report.json", make_qa_suite_report()),
                ("render_report.json", make_render_qa_report()),
                ("motion_report.json", make_motion_qa_report()),
            ):
                base_path = write_json(root / "base" / name, payload)
                cand_path = write_json(root / "cand" / name, copy.deepcopy(payload))
                code, out, err = run_cli(
                    ["--baseline", str(base_path), "--candidate", str(cand_path)]
                )
                self.assertEqual(code, cqr.EXIT_PASS, f"{name} failed: {out} {err}")
                self.assertIn("**PASS** (exit 0)", out)
                self.assertIn("| Report | Category | Metric |", out)

            json_out = root / "diff_summary.json"
            code, out, err = run_cli(
                [
                    "--baseline",
                    str(root / "base"),
                    "--candidate",
                    str(root / "cand"),
                    "--json-out",
                    str(json_out),
                ]
            )
            self.assertEqual(code, cqr.EXIT_PASS, err)
            self.assertEqual(err, "")
            self.assertIn("**PASS** (exit 0)", out)
            summary = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(summary["status"], "pass")
            self.assertEqual(summary["exit_code"], 0)
            self.assertEqual(summary["summary"]["regressions"], 0)
            self.assertEqual(set(summary["reports"]), {"qa-suite", "render-qa", "motion-qa"})

            hold_base = write_json(root / "hold_b.json", make_qa_holdout_report())
            hold_cand = write_json(root / "hold_c.json", make_qa_holdout_report())
            code, out, _ = run_cli(["--baseline", str(hold_base), "--candidate", str(hold_cand)])
            self.assertEqual(code, cqr.EXIT_PASS)
            self.assertIn("qa-holdout", out)

    def test_blake3_replay_digest_drift_hard_fails(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            base = make_qa_suite_report()
            cand = make_qa_suite_report()
            cand["replay_digest"] = DIGEST_B
            b_path = write_json(root / "suite_b.json", base)
            c_path = write_json(root / "suite_c.json", cand)
            code, out, _ = run_cli(["--baseline", str(b_path), "--candidate", str(c_path), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            payload = json.loads(out)
            self.assertTrue(
                any(r["category"] == "replay_digest" and r["delta"] == "DRIFT" for r in payload["regressions"])
            )

            m_base = make_motion_qa_report()
            m_cand = make_motion_qa_report()
            m_cand["atlas_digest"] = DIGEST_C
            mb = write_json(root / "motion_b.json", m_base)
            mc = write_json(root / "motion_c.json", m_cand)
            code, out, _ = run_cli(["--baseline", str(mb), "--candidate", str(mc)])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            self.assertIn("DRIFT", out)
            self.assertIn("atlas_digest", out)

            m_cand2 = make_motion_qa_report()
            m_cand2["samples"][1]["replay_digest"] = DIGEST_C
            mc2 = write_json(root / "motion_c2.json", m_cand2)
            code, out, _ = run_cli(["--baseline", str(mb), "--candidate", str(mc2), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            payload2 = json.loads(out)
            self.assertTrue(
                any(r["metric"] == "samples.replay_digest" for r in payload2["regressions"])
            )

    def test_frame_time_regression_and_configurable_threshold(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            base = make_render_qa_report()
            cand = make_render_qa_report()
            cand["timing"][0]["p95_ms"] = 11.5  # +15%
            b_path = write_json(root / "render_b.json", base)
            c_path = write_json(root / "render_c.json", cand)

            code, out, _ = run_cli(["--baseline", str(b_path), "--candidate", str(c_path)])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            self.assertIn("+15.00%", out)

            code, out, _ = run_cli(
                [
                    "--baseline",
                    str(b_path),
                    "--candidate",
                    str(c_path),
                    "--max-frame-regression-pct",
                    "20.0",
                ]
            )
            self.assertEqual(code, cqr.EXIT_PASS)
            self.assertIn("**PASS** (exit 0)", out)

            cand_p50 = make_render_qa_report()
            cand_p50["timing"][0]["p50_ms"] = 8.64  # +8%
            c_p50 = write_json(root / "render_p50.json", cand_p50)
            code, _, _ = run_cli(["--baseline", str(b_path), "--candidate", str(c_p50)])
            self.assertEqual(code, cqr.EXIT_PASS)
            code, out, _ = run_cli(
                [
                    "--baseline",
                    str(b_path),
                    "--candidate",
                    str(c_p50),
                    "--max-frame-regression-pct",
                    "5.0",
                ]
            )
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            self.assertIn("p50_ms", out)

            base_edge = make_render_qa_report()
            cand_edge = make_render_qa_report()
            base_edge["timing"][0]["p95_ms"] = 16.2
            cand_edge["timing"][0]["p95_ms"] = 16.9
            be = write_json(root / "render_be.json", base_edge)
            ce = write_json(root / "render_ce.json", cand_edge)
            code, out, _ = run_cli(["--baseline", str(be), "--candidate", str(ce)])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            self.assertIn("release budget", out)

    def test_continuity_crossed_layer_and_scalp_exposure_regressions(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            base = make_motion_qa_report()
            b_path = write_json(root / "motion_b.json", base)

            # 1. Leg continuity jump & seam regression
            cand_cont = copy.deepcopy(base)
            cand_cont["joint_continuity"]["session"]["peak_jump"]["legs"]["radps"] = 13.7
            cand_cont["joint_continuity"]["idle_loop"]["seam_step_deg"] = 0.40
            c_cont = write_json(root / "motion_cont.json", cand_cont)
            code, out, _ = run_cli(["--baseline", str(b_path), "--candidate", str(c_cont), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            payload = json.loads(out)
            reg_metrics = {r["metric"] for r in payload["regressions"]}
            self.assertIn("continuity.session.legs_jump", reg_metrics)
            self.assertIn("continuity.idle_loop.seam_step_deg", reg_metrics)

            # 2. Crossed-layer regression (soft_tissue.layers.crossed + negative cloth gap)
            cand_layer = copy.deepcopy(base)
            cand_layer["soft_tissue"]["layers"]["crossed"] = 2
            cand_layer["soft_tissue"]["layers"]["least_open_share"] = 0.0
            cand_layer["regional"]["cloth"]["min_layer_gap_mm"] = -0.4
            c_layer = write_json(root / "motion_layer.json", cand_layer)
            code, out, _ = run_cli(["--baseline", str(b_path), "--candidate", str(c_layer), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            payload = json.loads(out)
            reg_metrics = {r["metric"] for r in payload["regressions"]}
            self.assertIn("soft_tissue.layers.crossed", reg_metrics)
            self.assertIn("soft_tissue.layers.least_open_share", reg_metrics)
            self.assertIn("regional.cloth.min_layer_gap_mm", reg_metrics)

            # 3. Scalp-exposure regression in motion-qa angles
            cand_scalp = copy.deepcopy(base)
            cand_scalp["angles"][0]["scalp"]["exposed_vertices"] = 6
            cand_scalp["angles"][0]["scalp"]["ratio"] = 0.97
            cand_scalp["angles"][0]["scalp"]["passed"] = False
            cand_scalp["angles"][0]["errors"] = ["exposed scalp"]
            cand_scalp["tune_pass"] = False
            c_scalp = write_json(root / "motion_scalp.json", cand_scalp)
            code, out, _ = run_cli(["--baseline", str(b_path), "--candidate", str(c_scalp), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            payload = json.loads(out)
            self.assertTrue(any(r["category"] == "scalp_exposure" for r in payload["regressions"]))

            # 4. Scalp-exposure regression in qa-holdout (Aster colour crown_patch_px)
            hold_base = make_qa_holdout_report()
            hold_base["tune"]["shots"][0]["scalp"] = None
            hold_base["tune"]["shots"][0]["crown_patch_px"] = 1
            hold_cand = copy.deepcopy(hold_base)
            hold_cand["tune"]["shots"][0]["crown_patch_px"] = 70
            hold_cand["tune"]["shots"][0]["errors"] = ["exposed scalp"]
            hold_cand["tune"]["passed"] = False
            hb = write_json(root / "hold_b.json", hold_base)
            hc = write_json(root / "hold_c.json", hold_cand)
            code, out, _ = run_cli(["--baseline", str(hb), "--candidate", str(hc)])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            self.assertIn("crown_patch_px", out)

    def test_improved_metrics_pass_and_report_improvements(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            r_base = make_render_qa_report()
            r_cand = make_render_qa_report()
            r_cand["timing"][0]["p50_ms"] = 6.4
            r_cand["timing"][0]["p95_ms"] = 8.0
            r_cand["scenes"][0]["visible_px"] = 0

            m_base = make_motion_qa_report()
            m_base["soft_tissue"]["layers"]["crossed"] = 2
            m_base["soft_tissue"]["layers"]["least_open_share"] = 0.40
            m_base["regional"]["cloth"]["min_layer_gap_mm"] = 0.8
            m_base["angles"][0]["scalp"]["exposed_vertices"] = 2
            m_base["angles"][0]["scalp"]["ratio"] = 0.99

            m_cand = copy.deepcopy(m_base)
            m_cand["joint_continuity"]["session"]["peak_jump"]["legs"]["radps"] = 9.5
            m_cand["soft_tissue"]["layers"]["crossed"] = 0
            m_cand["soft_tissue"]["layers"]["least_open_share"] = 0.85
            m_cand["regional"]["cloth"]["min_layer_gap_mm"] = 1.9
            m_cand["angles"][0]["scalp"]["exposed_vertices"] = 0
            m_cand["angles"][0]["scalp"]["ratio"] = 1.0

            write_json(root / "base" / "render_report.json", r_base)
            write_json(root / "cand" / "render_report.json", r_cand)
            write_json(root / "base" / "motion_report.json", m_base)
            write_json(root / "cand" / "motion_report.json", m_cand)

            code, md, err = run_cli(
                ["--baseline", str(root / "base"), "--candidate", str(root / "cand")]
            )
            self.assertEqual(code, cqr.EXIT_PASS, err)
            self.assertIn("**PASS** (exit 0)", md)
            self.assertIn("IMPROVED", md)

            code, out_json, _ = run_cli(
                ["--baseline", str(root / "base"), "--candidate", str(root / "cand"), "--json"]
            )
            self.assertEqual(code, cqr.EXIT_PASS)
            payload = json.loads(out_json)
            self.assertEqual(payload["summary"]["regressions"], 0)
            self.assertGreaterEqual(payload["summary"]["improved"], 6)

    def test_dropped_measurements_and_null_verdicts_fail_exit_1(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            # Render-QA dropped sections
            r_base = make_render_qa_report()
            rb = write_json(root / "r_base.json", r_base)
            render_drop_cases = [
                ("holes_empty", lambda d: d.__setitem__("holes", [])),
                ("soft_tissue_empty", lambda d: d.__setitem__("soft_tissue", [])),
                ("scenes_empty", lambda d: d.__setitem__("scenes", [])),
                ("body_shade_null", lambda d: d.__setitem__("body_shade", None)),
                ("face_shade_empty", lambda d: d.__setitem__("face_shade", [])),
                ("look_null", lambda d: d.__setitem__("look", None)),
                ("timing_p95_null", lambda d: d["timing"][0].__setitem__("p95_ms", None)),
            ]
            for label, mutate in render_drop_cases:
                cand = copy.deepcopy(r_base)
                mutate(cand)
                rc = write_json(root / f"r_{label}.json", cand)
                code, out, err = run_cli(["--baseline", str(rb), "--candidate", str(rc), "--json"])
                self.assertEqual(code, cqr.EXIT_REGRESSION, f"{label}: {out} {err}")
                payload = json.loads(out)
                self.assertGreater(payload["summary"]["regressions"], 0, label)

            # Motion-QA dropped sections and true -> null verdicts
            m_base = make_motion_qa_report()
            mb = write_json(root / "m_base.json", m_base)
            motion_drop_cases = [
                ("regional_null", lambda d: d.__setitem__("regional", None)),
                ("regional_cloth_null", lambda d: d["regional"].__setitem__("cloth", None)),
                ("cloth_gap_null", lambda d: d["regional"]["cloth"].__setitem__("min_layer_gap_mm", None)),
                ("soft_tissue_null", lambda d: d.__setitem__("soft_tissue", None)),
                ("soft_layers_null", lambda d: d["soft_tissue"].__setitem__("layers", None)),
                ("joint_continuity_null", lambda d: d.__setitem__("joint_continuity", None)),
                ("joint_continuity_pass_null", lambda d: d.__setitem__("joint_continuity_pass", None)),
                ("tune_pass_null", lambda d: d.__setitem__("tune_pass", None)),
                ("holdout_pass_null", lambda d: d.__setitem__("holdout_pass", None)),
                ("framing_null", lambda d: d["angles"][0].__setitem__("framing", None)),
            ]
            for label, mutate in motion_drop_cases:
                cand = copy.deepcopy(m_base)
                mutate(cand)
                mc = write_json(root / f"m_{label}.json", cand)
                code, out, err = run_cli(["--baseline", str(mb), "--candidate", str(mc), "--json"])
                self.assertEqual(code, cqr.EXIT_REGRESSION, f"{label}: {out} {err}")
                payload = json.loads(out)
                self.assertGreater(payload["summary"]["regressions"], 0, label)

    def test_removed_candidate_fields_never_default_to_passing_exit_1(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)

            # Render-QA removed-field cases (omitted and null variants):
            # 1. holes[].holes_px
            # 2. soft_tissue[].holes_px
            # 3. scenes[].visible_px
            # 4. failures key omitted entirely (and null)
            r_base = make_render_qa_report()
            rb = write_json(root / "r_base.json", r_base)
            render_removed_cases = [
                ("holes_px_omitted", lambda d: d["holes"][0].pop("holes_px"), "holes_px"),
                ("holes_px_null", lambda d: d["holes"][0].__setitem__("holes_px", None), "holes_px"),
                ("soft_tissue_holes_px_omitted", lambda d: d["soft_tissue"][0].pop("holes_px"), "holes_px"),
                ("soft_tissue_holes_px_null", lambda d: d["soft_tissue"][0].__setitem__("holes_px", None), "holes_px"),
                ("scenes_visible_px_omitted", lambda d: d["scenes"][0].pop("visible_px"), "visible_px"),
                ("scenes_visible_px_null", lambda d: d["scenes"][0].__setitem__("visible_px", None), "visible_px"),
                ("failures_key_omitted", lambda d: d.pop("failures"), "failures"),
                ("failures_key_null", lambda d: d.__setitem__("failures", None), "failures"),
            ]
            for label, mutate, expected_metric_substr in render_removed_cases:
                cand = copy.deepcopy(r_base)
                mutate(cand)
                rc = write_json(root / f"r_{label}.json", cand)
                code, out, err = run_cli(["--baseline", str(rb), "--candidate", str(rc), "--json"])
                self.assertEqual(code, cqr.EXIT_REGRESSION, f"{label}: {out} {err}")
                payload = json.loads(out)
                self.assertTrue(
                    any(
                        r["delta"] == "MISSING" and expected_metric_substr in r["metric"]
                        for r in payload["regressions"]
                    ),
                    f"{label}: expected MISSING regression matching {expected_metric_substr!r}, got {payload['regressions']}",
                )

            # Motion-QA removed-field cases (omitted and null variants):
            # 5. soft_tissue.layers.crossed
            # 6. joint_continuity.session.passed
            # 7. samples[0].solver.max_length_error_mm (while samples[1] still has it)
            # 8. samples[0].solver.invalid (while samples[1] still has it)
            m_base = make_motion_qa_report()
            # Give sample 0 a higher baseline error than sample 1 so dropping sample 0's
            # max_length_error_mm also verifies it cannot be misreported as an improvement.
            m_base["samples"][0]["solver"]["max_length_error_mm"] = 0.25
            mb = write_json(root / "m_base.json", m_base)
            motion_removed_cases = [
                (
                    "soft_tissue_layers_crossed_omitted",
                    lambda d: d["soft_tissue"]["layers"].pop("crossed"),
                    "soft_tissue.layers.crossed",
                ),
                (
                    "soft_tissue_layers_crossed_null",
                    lambda d: d["soft_tissue"]["layers"].__setitem__("crossed", None),
                    "soft_tissue.layers.crossed",
                ),
                (
                    "joint_continuity_session_passed_omitted",
                    lambda d: d["joint_continuity"]["session"].pop("passed"),
                    "continuity.session.passed",
                ),
                (
                    "joint_continuity_session_passed_null",
                    lambda d: d["joint_continuity"]["session"].__setitem__("passed", None),
                    "continuity.session.passed",
                ),
                (
                    "sample0_solver_max_length_error_omitted",
                    lambda d: d["samples"][0]["solver"].pop("max_length_error_mm"),
                    "samples[0].solver.max_length_error_mm",
                ),
                (
                    "sample0_solver_max_length_error_null",
                    lambda d: d["samples"][0]["solver"].__setitem__("max_length_error_mm", None),
                    "samples[0].solver.max_length_error_mm",
                ),
                (
                    "sample0_solver_invalid_omitted",
                    lambda d: d["samples"][0]["solver"].pop("invalid"),
                    "samples[0].solver.invalid",
                ),
                (
                    "sample0_solver_invalid_null",
                    lambda d: d["samples"][0]["solver"].__setitem__("invalid", None),
                    "samples[0].solver.invalid",
                ),
                (
                    "sample0_solver_obj_omitted",
                    lambda d: d["samples"][0].pop("solver"),
                    "samples[0].solver",
                ),
            ]
            for label, mutate, expected_metric in motion_removed_cases:
                cand = copy.deepcopy(m_base)
                mutate(cand)
                mc = write_json(root / f"m_{label}.json", cand)
                code, out, err = run_cli(["--baseline", str(mb), "--candidate", str(mc), "--json"])
                self.assertEqual(code, cqr.EXIT_REGRESSION, f"{label}: {out} {err}")
                payload = json.loads(out)
                self.assertTrue(
                    any(
                        r["delta"] == "MISSING" and r["metric"] == expected_metric
                        for r in payload["regressions"]
                    ),
                    f"{label}: expected MISSING regression for {expected_metric!r}, got {payload['regressions']}",
                )
                self.assertEqual(
                    payload["summary"]["improved"],
                    0,
                    f"{label}: dropped field must not produce false IMPROVED rows",
                )

            # Also verify per-sample solver.invalid=True fails exit 1.
            cand_inv = copy.deepcopy(m_base)
            cand_inv["samples"][1]["solver"]["invalid"] = True
            mc_inv = write_json(root / "m_sample1_invalid.json", cand_inv)
            code, out, err = run_cli(["--baseline", str(mb), "--candidate", str(mc_inv), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION, f"sample1_invalid: {out} {err}")
            payload_inv = json.loads(out)
            self.assertTrue(
                any(r["metric"] == "samples[1].solver.invalid" for r in payload_inv["regressions"])
            )

    def test_render_metadata_mismatch_warns(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            base = make_render_qa_report()
            cand = copy.deepcopy(base)
            cand["optimized"] = False
            cand["part"] = "Timing"
            cand["adapter"] = "AMD Radeon RX 7900 XTX"
            cand["avatar_sha256"] = "f" * 64
            rb = write_json(root / "rb.json", base)
            rc = write_json(root / "rc.json", cand)

            code, md, _ = run_cli(["--baseline", str(rb), "--candidate", str(rc)])
            self.assertEqual(code, cqr.EXIT_PASS)
            self.assertIn("## Warnings", md)
            for key in ("optimized", "part", "adapter", "avatar_sha256"):
                self.assertIn(key, md)

            code, out_json, _ = run_cli(["--baseline", str(rb), "--candidate", str(rc), "--json"])
            self.assertEqual(code, cqr.EXIT_PASS)
            payload = json.loads(out_json)
            warn_metrics = {w["metric"] for w in payload["warnings"]}
            self.assertEqual(warn_metrics, {"optimized", "part", "adapter", "avatar_sha256"})

    def test_malformed_json_bad_types_overflow_deep_json_and_unwritable_json_out_exit_2(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            valid = write_json(root / "valid.json", make_qa_suite_report())
            render_valid = write_json(root / "render_valid.json", make_render_qa_report())
            motion_valid = write_json(root / "motion_valid.json", make_motion_qa_report())

            # 1. Broken JSON syntax
            broken = root / "broken.json"
            broken.write_text("{not valid json", encoding="utf-8")
            code, _, err = run_cli(["--baseline", str(valid), "--candidate", str(broken)])
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("Malformed JSON", err)

            # 2. Non-object top-level JSON
            arr = root / "array.json"
            arr.write_text("[1, 2, 3]", encoding="utf-8")
            code, _, err = run_cli(["--baseline", str(valid), "--candidate", str(arr)])
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("top-level JSON object", err)

            # 3. NaN constant rejected
            nan_file = root / "nan.json"
            nan_file.write_text(
                '{"schema_version": 1, "mode": "render-qa", "timing": [{"p95_ms": NaN}]}',
                encoding="utf-8",
            )
            code, _, err = run_cli(["--baseline", str(render_valid), "--candidate", str(nan_file)])
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("NaN", err)

            # 4. Integer overflow (10**400) rejected cleanly as exit 2
            huge = root / "huge.json"
            huge_text = json.dumps(make_render_qa_report()).replace('"p95_ms": 10.0', '"p95_ms": 1' + ('0' * 400))
            huge.write_text(huge_text, encoding="utf-8")
            code, _, err = run_cli(["--baseline", str(render_valid), "--candidate", str(huge)])
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("overflow", err.lower())

            # 5. Deeply nested JSON (RecursionError) exits 2
            deep = root / "deep.json"
            deep.write_text('{"a":' * 1500 + '{}' + '}' * 1500, encoding="utf-8")
            code, _, err = run_cli(["--baseline", str(valid), "--candidate", str(deep)])
            self.assertEqual(code, cqr.EXIT_ERROR)
            with patch("compare_qa_reports.json.loads", side_effect=RecursionError("max depth")):
                code, _, err = run_cli(["--baseline", str(valid), "--candidate", str(valid)])
                self.assertEqual(code, cqr.EXIT_ERROR)
                self.assertIn("Malformed JSON", err)

            # 6. Non-dict entries in holes / soft_tissue / scenes / angles exit 2 (not AttributeError)
            for field in ("holes", "soft_tissue", "scenes"):
                bad_render = make_render_qa_report()
                bad_render[field] = [123]
                bad_path = write_json(root / f"bad_{field}.json", bad_render)
                code, _, err = run_cli(["--baseline", str(render_valid), "--candidate", str(bad_path)])
                self.assertEqual(code, cqr.EXIT_ERROR, f"{field}: {err}")
                self.assertIn("Expected object", err)

            bad_framing = make_motion_qa_report()
            bad_framing["angles"][0]["framing"] = "not-a-dict"
            bf_path = write_json(root / "bad_framing.json", bad_framing)
            code, _, err = run_cli(["--baseline", str(motion_valid), "--candidate", str(bf_path)])
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("Expected object", err)

            # 7. Unrecognized schema, mismatched schemas, bool pretending to be float
            unknown = write_json(root / "unknown.json", {"hello": "world"})
            code, _, _ = run_cli(["--baseline", str(valid), "--candidate", str(unknown)])
            self.assertEqual(code, cqr.EXIT_ERROR)

            code, _, _ = run_cli(["--baseline", str(valid), "--candidate", str(render_valid)])
            self.assertEqual(code, cqr.EXIT_ERROR)

            bad_type = make_render_qa_report()
            bad_type["timing"][0]["p95_ms"] = True
            bad_path = write_json(root / "bad_type.json", bad_type)
            code, _, err = run_cli(["--baseline", str(render_valid), "--candidate", str(bad_path)])
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("finite number", err)

            # 8. Unwritable --json-out on BOTH pass path and error path exits 2 (not OSError)
            bad_out = root / "no_such_dir" / "nested" / "out.json"
            code, _, err = run_cli(
                ["--baseline", str(valid), "--candidate", str(valid), "--json-out", str(bad_out)]
            )
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("--json-out", err)

            code, _, err = run_cli(
                ["--baseline", str(valid), "--candidate", str(broken), "--json-out", str(bad_out)]
            )
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("--json-out", err)

            # 9. Missing file, empty directory, and negative threshold
            code, _, _ = run_cli(["--baseline", str(valid), "--candidate", str(root / "nope.json")])
            self.assertEqual(code, cqr.EXIT_ERROR)

            empty_a = root / "empty_a"
            empty_b = root / "empty_b"
            empty_a.mkdir()
            empty_b.mkdir()
            code, _, _ = run_cli(["--baseline", str(empty_a), "--candidate", str(empty_b)])
            self.assertEqual(code, cqr.EXIT_ERROR)

            code, out_json, _ = run_cli(
                [
                    "--baseline",
                    str(valid),
                    "--candidate",
                    str(valid),
                    "--max-frame-regression-pct",
                    "-1.0",
                    "--json",
                ]
            )
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertEqual(json.loads(out_json)["exit_code"], cqr.EXIT_ERROR)

    def test_directory_missing_candidate_report_and_subprocess_exit_codes(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            suite = make_qa_suite_report()
            render = make_render_qa_report()
            write_json(root / "base" / "qa_report.json", suite)
            write_json(root / "base" / "render_report.json", render)
            write_json(root / "cand" / "qa_report.json", suite)

            code, out, _ = run_cli(
                ["--baseline", str(root / "base"), "--candidate", str(root / "cand")]
            )
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            self.assertIn("render_report.json", out)

            code, out, _ = run_cli(
                [
                    "--baseline",
                    str(root / "base" / "qa_report.json"),
                    "--candidate",
                    str(root / "cand"),
                ]
            )
            self.assertEqual(code, cqr.EXIT_PASS)

            # Subprocess exit codes (0 pass, 1 regression, 2 error including non-dict entry)
            script = Path(__file__).resolve().parent / "compare_qa_reports.py"
            qb = write_json(root / "qb.json", suite)
            q_bad_luma = make_qa_suite_report()
            q_bad_luma["shots"][0]["mean_luminance"] = 0.5
            qc = write_json(root / "qc.json", q_bad_luma)

            res_pass = subprocess.run(
                [sys.executable, "-I", "-B", str(script), "--baseline", str(qb), "--candidate", str(qb)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res_pass.returncode, 0, res_pass.stderr)

            res_reg = subprocess.run(
                [sys.executable, "-I", "-B", str(script), "--baseline", str(qb), "--candidate", str(qc)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res_reg.returncode, 1, res_reg.stderr)

            bad_render = make_render_qa_report()
            bad_render["holes"] = ["not-a-dict"]
            rb = write_json(root / "rb.json", render)
            r_bad = write_json(root / "r_bad.json", bad_render)
            res_err = subprocess.run(
                [sys.executable, "-I", "-B", str(script), "--baseline", str(rb), "--candidate", str(r_bad)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res_err.returncode, 2, res_err.stdout + res_err.stderr)


if __name__ == "__main__":
    unittest.main()
