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

    def test_holdout_seeded_and_parity_regressions_and_missing_fail_exit_1(self) -> None:
        def make_parity_entry(name: str, geom_sha: str = DIGEST_A) -> dict:
            return {
                "name": name,
                "passed": True,
                "beauty_geometry_sha256": geom_sha,
                "clay_geometry_sha256": geom_sha,
                "coverage_mismatches": 0,
                "id_mismatches": 0,
                "depth_mismatches": 0,
                "non_neutral_clay_pixels": 0,
                "invalid_depth_pixels": 0,
            }

        def make_seeded(yaw: int = 17, avatar_sha: str = "0" * 64) -> dict:
            return {
                "yaw_deg": yaw,
                "avatar_sha256": avatar_sha,
                "passed": True,
                "shot": {
                    "yaw_deg": yaw,
                    "path": f"seeded-yaw{yaw:+d}.png",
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
                },
            }

        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            base = make_qa_holdout_report()
            base["seeded"] = make_seeded()
            base["parity"] = [make_parity_entry("yaw-60"), make_parity_entry("yaw+17")]
            b_path = write_json(root / "hb.json", base)

            # 1. Identical seeded + parity passes
            c_same = write_json(root / "hc_same.json", copy.deepcopy(base))
            code, out, err = run_cli(["--baseline", str(b_path), "--candidate", str(c_same), "--json"])
            self.assertEqual(code, cqr.EXIT_PASS, f"{out} {err}")
            payload = json.loads(out)
            self.assertTrue(any(d["category"] == "parity" and d["status"] == "PASS" for d in payload["diffs"]))

            # 2. Failed seeded (exposed scalp) fails exit 1
            cand_seeded_fail = copy.deepcopy(base)
            cand_seeded_fail["seeded"]["passed"] = False
            cand_seeded_fail["seeded"]["shot"]["errors"] = ["exposed scalp"]
            cand_seeded_fail["seeded"]["shot"]["scalp"]["passed"] = False
            cand_seeded_fail["seeded"]["shot"]["scalp"]["exposed_vertices"] = 4
            c_sf = write_json(root / "hc_sf.json", cand_seeded_fail)
            code, out, _ = run_cli(["--baseline", str(b_path), "--candidate", str(c_sf), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            self.assertTrue(any("seeded" in r["metric"] for r in json.loads(out)["regressions"]))

            # 3. Forged seeded.passed=True with shot.errors fails exit 1
            cand_seeded_err = copy.deepcopy(base)
            cand_seeded_err["seeded"]["shot"]["errors"] = ["clipped"]
            c_se = write_json(root / "hc_se.json", cand_seeded_err)
            code, _, _ = run_cli(["--baseline", str(b_path), "--candidate", str(c_se)])
            self.assertEqual(code, cqr.EXIT_REGRESSION)

            # 4. Dropped seeded fails exit 1
            cand_no_seeded = copy.deepcopy(base)
            cand_no_seeded.pop("seeded")
            c_ns = write_json(root / "hc_ns.json", cand_no_seeded)
            code, _, _ = run_cli(["--baseline", str(b_path), "--candidate", str(c_ns)])
            self.assertEqual(code, cqr.EXIT_REGRESSION)

            # 5. Failed parity (id_mismatches + depth_mismatches), forged passed=True, error entry,
            #    missing parity array, dropped pair, and extra failing pair all fail exit 1.
            parity_fail_cases = [
                ("parity_failed", lambda d: d["parity"][0].update({"passed": False, "id_mismatches": 9999, "depth_mismatches": 500})),
                ("parity_forged_mismatch", lambda d: d["parity"][0].update({"passed": True, "id_mismatches": 1})),
                ("parity_forged_hash", lambda d: d["parity"][0].update({"passed": True, "clay_geometry_sha256": DIGEST_B})),
                ("parity_missing_count", lambda d: d["parity"][0].pop("coverage_mismatches")),
                ("parity_error_entry", lambda d: d["parity"].__setitem__(0, {"name": "yaw-60", "passed": False, "error": "Beauty has no posed geometry"})),
                ("parity_omitted", lambda d: d.pop("parity")),
                ("parity_dropped_pair", lambda d: d["parity"].pop()),
                ("parity_extra_failing", lambda d: d["parity"].append({"name": "yaw+90", "passed": False, "id_mismatches": 3})),
            ]
            for label, mutate in parity_fail_cases:
                cand = copy.deepcopy(base)
                mutate(cand)
                cp = write_json(root / f"hc_{label}.json", cand)
                code, out, _ = run_cli(["--baseline", str(b_path), "--candidate", str(cp), "--json"])
                self.assertEqual(code, cqr.EXIT_REGRESSION, f"{label}: {out}")

            # 6. Pre-PR-#262 baseline (no seeded/parity) still catches candidate failing seeded or parity
            legacy_base = make_qa_holdout_report()
            lb = write_json(root / "legacy_hb.json", legacy_base)
            cand_from_legacy = copy.deepcopy(legacy_base)
            cand_from_legacy["seeded"] = make_seeded()
            cand_from_legacy["seeded"]["passed"] = False
            cand_from_legacy["seeded"]["shot"]["errors"] = ["exposed scalp"]
            cand_from_legacy["parity"] = [{"name": "yaw-60", "passed": False, "id_mismatches": 5}]
            cfl = write_json(root / "legacy_hc.json", cand_from_legacy)
            code, out, _ = run_cli(["--baseline", str(lb), "--candidate", str(cfl), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            reg_cats = {r["category"] for r in json.loads(out)["regressions"]}
            self.assertIn("parity", reg_cats)

            # 7. Legitimate seeded yaw change (+17 -> +23) renames parity pair yaw+17 -> yaw+23:
            #    PASS with WARN on seeded.yaw_deg (no false missing-parity regression), and
            #    REGRESSION if the renamed seeded parity pair fails or is missing.
            cand_warn = copy.deepcopy(base)
            cand_warn["parity"][0]["beauty_geometry_sha256"] = DIGEST_B
            cand_warn["parity"][0]["clay_geometry_sha256"] = DIGEST_B
            cand_warn["seeded"]["yaw_deg"] = 23
            cand_warn["seeded"]["shot"]["yaw_deg"] = 23
            cand_warn["seeded"]["shot"]["path"] = "seeded-yaw+23.png"
            cand_warn["parity"][1] = make_parity_entry("yaw+23", geom_sha=DIGEST_C)
            cw = write_json(root / "hc_warn.json", cand_warn)
            code, out, _ = run_cli(["--baseline", str(b_path), "--candidate", str(cw), "--json"])
            self.assertEqual(code, cqr.EXIT_PASS, out)
            payload_warn = json.loads(out)
            self.assertEqual(payload_warn["summary"]["regressions"], 0)
            warn_metrics = {w["metric"] for w in payload_warn["warnings"]}
            self.assertIn("seeded.yaw_deg", warn_metrics)
            self.assertIn("parity.yaw-60.geometry_sha256", warn_metrics)

            cand_renamed_fail = copy.deepcopy(cand_warn)
            cand_renamed_fail["parity"][1]["passed"] = False
            cand_renamed_fail["parity"][1]["id_mismatches"] = 4
            crf = write_json(root / "hc_renamed_fail.json", cand_renamed_fail)
            code, out, _ = run_cli(["--baseline", str(b_path), "--candidate", str(crf), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION, out)
            self.assertTrue(any(r["metric"] == "parity.yaw+23" for r in json.loads(out)["regressions"]))

            cand_renamed_hash_fail = copy.deepcopy(cand_warn)
            cand_renamed_hash_fail["parity"][1]["clay_geometry_sha256"] = DIGEST_B
            crhf = write_json(root / "hc_renamed_hash_fail.json", cand_renamed_hash_fail)
            code, out, _ = run_cli(["--baseline", str(b_path), "--candidate", str(crhf), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION, out)
            self.assertTrue(any(r["metric"] == "parity.yaw+23" for r in json.loads(out)["regressions"]))

            cand_renamed_missing = copy.deepcopy(cand_warn)
            cand_renamed_missing["parity"].pop()
            crm = write_json(root / "hc_renamed_missing.json", cand_renamed_missing)
            code, out, _ = run_cli(["--baseline", str(b_path), "--candidate", str(crm), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION, out)
            self.assertTrue(any(r["metric"] == "parity.yaw+23" for r in json.loads(out)["regressions"]))

    def test_holdout_pinned_thresholds_reject_relaxed_limits_and_failing_ratios(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            base = make_qa_holdout_report()
            hb = write_json(root / "hb.json", base)

            # Candidate lowers holdout thresholds 80/55 -> 1/0 and claims passed=True with 5%/1% measured
            cand_cheat = copy.deepcopy(base)
            cand_cheat["holdout"]["min_ratio_pct"] = 1
            cand_cheat["holdout"]["min_mirror_dice_pct"] = 0
            cand_cheat["holdout"]["passed"] = True
            cand_cheat["holdout"]["pairs"][0].update(
                {
                    "area_ratio_pct": 5,
                    "median_width_ratio_pct": 5,
                    "height_ratio_pct": 5,
                    "mirror_dice_pct": 1,
                    "passed": True,
                }
            )
            hc_cheat = write_json(root / "hc_cheat.json", cand_cheat)

            code, out, _ = run_cli(["--baseline", str(hb), "--candidate", str(hc_cheat), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION, out)
            reg_metrics = {r["metric"] for r in json.loads(out)["regressions"]}
            for expected in (
                "holdout.min_ratio_pct",
                "holdout.min_mirror_dice_pct",
                "holdout pair +/-45.area_ratio_pct",
                "holdout pair +/-45.median_width_ratio_pct",
                "holdout pair +/-45.height_ratio_pct",
                "holdout pair +/-45.mirror_dice_pct",
            ):
                self.assertIn(expected, reg_metrics, f"Missing regression for {expected}")

            # Even with --allow-threshold-relaxation, measured 5%/1% still fails pinned 80/55 limits
            code, out, _ = run_cli(
                ["--baseline", str(hb), "--candidate", str(hc_cheat), "--allow-threshold-relaxation", "--json"]
            )
            self.assertEqual(code, cqr.EXIT_REGRESSION, out)
            reg_metrics = {r["metric"] for r in json.loads(out)["regressions"]}
            self.assertIn("holdout pair +/-45.area_ratio_pct", reg_metrics)
            self.assertIn("holdout pair +/-45.mirror_dice_pct", reg_metrics)

            # Loosening thresholds alone while pairs still pass baseline limits fails by default, warns with flag
            cand_loose = copy.deepcopy(base)
            cand_loose["holdout"]["min_ratio_pct"] = 50
            hc_loose = write_json(root / "hc_loose.json", cand_loose)
            code, _, _ = run_cli(["--baseline", str(hb), "--candidate", str(hc_loose)])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            code, out, _ = run_cli(
                ["--baseline", str(hb), "--candidate", str(hc_loose), "--allow-threshold-relaxation", "--json"]
            )
            self.assertEqual(code, cqr.EXIT_PASS, out)
            self.assertTrue(any(w["metric"] == "holdout.min_ratio_pct" for w in json.loads(out)["warnings"]))

    def test_render_qa_parity_regressions_and_missing_fail_exit_1(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            base = make_render_qa_report()
            base["parity"] = [
                {
                    "name": "face",
                    "passed": True,
                    "beauty_geometry_sha256": DIGEST_A,
                    "clay_geometry_sha256": DIGEST_A,
                    "coverage_mismatches": 0,
                    "id_mismatches": 0,
                    "depth_mismatches": 0,
                    "non_neutral_clay_pixels": 0,
                    "invalid_depth_pixels": 0,
                }
            ]
            rb = write_json(root / "rb.json", base)

            # Identical passes
            rc_ok = write_json(root / "rc_ok.json", copy.deepcopy(base))
            code, _, _ = run_cli(["--baseline", str(rb), "--candidate", str(rc_ok)])
            self.assertEqual(code, cqr.EXIT_PASS)

            # Failed parity in render-qa fails exit 1
            cand_bad = copy.deepcopy(base)
            cand_bad["parity"][0]["passed"] = False
            cand_bad["parity"][0]["id_mismatches"] = 500
            rc_bad = write_json(root / "rc_bad.json", cand_bad)
            code, out, _ = run_cli(["--baseline", str(rb), "--candidate", str(rc_bad), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            self.assertTrue(any(r["metric"] == "parity.face" for r in json.loads(out)["regressions"]))

            # Baseline without parity still catches candidate-only failing parity
            legacy_rb = write_json(root / "legacy_rb.json", make_render_qa_report())
            code, _, _ = run_cli(["--baseline", str(legacy_rb), "--candidate", str(rc_bad)])
            self.assertEqual(code, cqr.EXIT_REGRESSION)

            # Dropped parity fails exit 1
            cand_drop = copy.deepcopy(base)
            cand_drop["parity"] = []
            rc_drop = write_json(root / "rc_drop.json", cand_drop)
            code, _, _ = run_cli(["--baseline", str(rb), "--candidate", str(rc_drop)])
            self.assertEqual(code, cqr.EXIT_REGRESSION)

    def test_render_qa_candidate_threshold_relaxation_cannot_bypass_gates(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            base = make_render_qa_report()
            base["timing"][0]["p95_ms"] = 16.2
            rb = write_json(root / "rb.json", base)

            # Candidate relaxes every threshold and breaches every baseline limit with failures=[]
            cand = copy.deepcopy(base)
            cand["target_p95_ms"] = 9999.0
            cand["max_scene_px"] = 999999
            cand["min_shade_drop_pct"] = 0.0
            cand["max_face_step"] = 999.0
            cand["avatar_px_per_tie"] = 1
            cand["timing"][0]["p95_ms"] = 17.5
            cand["scenes"][0]["visible_px"] = 50
            cand["body_shade"]["drop_pct"] = 1.0
            cand["face_shade"][0]["max_step"] = 50.0
            cand["failures"] = []
            rc = write_json(root / "rc.json", cand)

            code, out, _ = run_cli(["--baseline", str(rb), "--candidate", str(rc), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            reg_metrics = {r["metric"] for r in json.loads(out)["regressions"]}
            for expected in (
                "target_p95_ms",
                "max_scene_px",
                "min_shade_drop_pct",
                "max_face_step",
                "avatar_px_per_tie",
                "Midday/Clear full (prepass) p95_ms",
                "scene 0 prepass visible_px",
                "body_shade.drop_pct",
                "face_shade.max_step",
            ):
                self.assertIn(expected, reg_metrics, f"Missing regression for {expected}")

            # Loosening a threshold alone (even with passing metrics) fails exit 1 by default
            cand_loose_only = copy.deepcopy(base)
            cand_loose_only["max_scene_px"] = 50
            rc_loose = write_json(root / "rc_loose.json", cand_loose_only)
            code, _, _ = run_cli(["--baseline", str(rb), "--candidate", str(rc_loose)])
            self.assertEqual(code, cqr.EXIT_REGRESSION)

            # With --allow-threshold-relaxation, loosening alone warns (exit 0),
            # while breaching baseline limits still fails (exit 1).
            code, out, _ = run_cli(
                ["--baseline", str(rb), "--candidate", str(rc_loose), "--allow-threshold-relaxation", "--json"]
            )
            self.assertEqual(code, cqr.EXIT_PASS)
            self.assertTrue(any(w["metric"] == "max_scene_px" for w in json.loads(out)["warnings"]))

            code, _, _ = run_cli(
                ["--baseline", str(rb), "--candidate", str(rc), "--allow-threshold-relaxation"]
            )
            self.assertEqual(code, cqr.EXIT_REGRESSION)

    def test_duplicate_json_keys_symlinks_oversized_and_schema_version_exit_2(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            rb = write_json(root / "rb.json", make_render_qa_report())

            # 1. Duplicate JSON keys rejected (prevents {"failures":["bad"],"failures":[]} bypass)
            dup = root / "dup.json"
            dup.write_text(
                '{"schema_version": 1, "mode": "render-qa", "failures": ["bad"], "failures": []}',
                encoding="utf-8",
            )
            code, _, err = run_cli(["--baseline", str(rb), "--candidate", str(dup)])
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("Duplicate JSON object key", err)

            # 2. Schema version mismatch and unsupported schema version rejected
            bad_ver = make_render_qa_report()
            bad_ver["schema_version"] = 2
            bv = write_json(root / "bv.json", bad_ver)
            code, _, err = run_cli(["--baseline", str(rb), "--candidate", str(bv)])
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("schema_version", err)

            no_ver = make_render_qa_report()
            no_ver.pop("schema_version")
            nv = write_json(root / "nv.json", no_ver)
            code, _, err = run_cli(["--baseline", str(rb), "--candidate", str(nv)])
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("Schema version mismatch", err)

            # 3. Symlink rejection (mocked deterministically for non-privileged Windows hosts)
            with patch.object(Path, "is_symlink", return_value=True):
                code, _, err = run_cli(["--baseline", str(rb), "--candidate", str(rb)])
                self.assertEqual(code, cqr.EXIT_ERROR)
                self.assertIn("symlink", err.lower())

            # 4. Bounded read enforces MAX_REPORT_BYTES without TOCTOU
            with patch.object(cqr, "MAX_REPORT_BYTES", 64):
                code, _, err = run_cli(["--baseline", str(rb), "--candidate", str(rb)])
                self.assertEqual(code, cqr.EXIT_ERROR)
                self.assertIn("byte limit", err)

    def test_candidate_only_extra_failing_items_never_silently_skipped(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)

            # 1. qa-suite extra blank shot
            sb = make_qa_suite_report()
            sc = copy.deepcopy(sb)
            sc["shots"].append(
                {
                    "path": "extra-blank.png",
                    "view": "extra",
                    "time": "Midday",
                    "weather": "Clear",
                    "mean_luminance": 0.0,
                    "luminance_variance": 0.0,
                }
            )
            code, _, _ = run_cli(
                ["--baseline", str(write_json(root / "sb.json", sb)), "--candidate", str(write_json(root / "sc.json", sc))]
            )
            self.assertEqual(code, cqr.EXIT_REGRESSION)

            # 2. qa-holdout extra failing shot and extra failing pair
            hb = make_qa_holdout_report()
            hc_shot = copy.deepcopy(hb)
            hc_shot["tune"]["shots"].append(
                {"yaw_deg": 90, "path": "tune-yaw+90.png", "scalp": None, "crown_patch_px": 0, "errors": ["exposed scalp"]}
            )
            code, _, _ = run_cli(
                ["--baseline", str(write_json(root / "hb.json", hb)), "--candidate", str(write_json(root / "hc_s.json", hc_shot))]
            )
            self.assertEqual(code, cqr.EXIT_REGRESSION)

            hc_pair = copy.deepcopy(hb)
            hc_pair["tune"]["pairs"].append({"abs_yaw_deg": 90, "passed": False})
            code, _, _ = run_cli(
                ["--baseline", str(root / "hb.json"), "--candidate", str(write_json(root / "hc_p.json", hc_pair))]
            )
            self.assertEqual(code, cqr.EXIT_REGRESSION)

            # 3. render-qa extra failing timing, holes, soft_tissue, scenes
            rb = make_render_qa_report()
            rb_path = write_json(root / "rb.json", rb)
            extra_render_cases = [
                ("timing", lambda d: d["timing"].append({"time": "Dusk", "weather": "Rain", "case": "full", "passes": "prepass", "p50_ms": 14.0, "p95_ms": 22.0})),
                ("holes", lambda d: d["holes"].append({"body": "high", "blink": 1.0, "view": "Body", "avatar_px": 80000, "holes_px": 999, "differing_px": 0, "control_differing_px": 0})),
                ("soft_tissue", lambda d: d["soft_tissue"].append({"view": "Body", "against": "cpu", "avatar_px": 80000, "holes_px": 4, "visible_px": 0, "moved_px": 500, "control_differing_px": 0})),
                ("scenes", lambda d: d["scenes"].append({"heading": 1, "passes": "culled", "visible_px": 99, "control_visible_px": 0})),
            ]
            for label, mutate in extra_render_cases:
                rc = copy.deepcopy(rb)
                mutate(rc)
                code, out, _ = run_cli(["--baseline", str(rb_path), "--candidate", str(write_json(root / f"rc_{label}.json", rc)), "--json"])
                self.assertEqual(code, cqr.EXIT_REGRESSION, f"{label}: {out}")

            # 4. motion-qa extra failing angle (exposed scalp / framing failure)
            mb = make_motion_qa_report()
            mc = copy.deepcopy(mb)
            mc["angles"].append(
                {
                    "yaw_deg": 90,
                    "split": "tune",
                    "framing": {"passed": False},
                    "scalp": {"visible_vertices": 200, "exposed_vertices": 5, "ratio": 0.95, "passed": False},
                    "errors": ["exposed scalp"],
                }
            )
            code, _, _ = run_cli(
                ["--baseline", str(write_json(root / "mb.json", mb)), "--candidate", str(write_json(root / "mc.json", mc))]
            )
            self.assertEqual(code, cqr.EXIT_REGRESSION)

    def test_render_look_soft_tissue_pose_effect_outlines_keys_and_json_out_overwrite(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)

            # 1. qa-suite visible_outlines drop to 0 in zzz style fails exit 1
            sb = make_qa_suite_report()
            sb["scene"]["render_style"] = "zzz"
            sb["scene"]["visible_outlines"] = 15
            sc = copy.deepcopy(sb)
            sc["scene"]["visible_outlines"] = 0
            code, out, _ = run_cli(
                ["--baseline", str(write_json(root / "sb.json", sb)), "--candidate", str(write_json(root / "sc.json", sc)), "--json"]
            )
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            self.assertTrue(any(r["metric"] == "scene.visible_outlines" for r in json.loads(out)["regressions"]))

            # 2. render-qa look empty {}, look limits/metrics, soft_tissue fields, pose_effect_px
            rb = make_render_qa_report()
            rb["look"].update(
                {
                    "play": [{"time": "Midday", "weather": "Clear", "heading": 0, "clipped_pct": 0.1, "near_black_pct": 1.0}],
                    "portraits": [{"view": "Face", "ratio": 2.4, "rejected": None}],
                    "avatar_pan": {"frames": 9, "pixels": 5000, "sparkle_pct": 0.0},
                }
            )
            rb_path = write_json(root / "rb.json", rb)
            detail_fail_cases = [
                ("look_empty", lambda d: d.__setitem__("look", {})),
                ("look_sparkle", lambda d: d["look"].__setitem__("pan_sparkle_pct", 0.5)),
                ("look_wall_foot", lambda d: d["look"].__setitem__("wall_foot_beyond_open_pct", 1.0)),
                ("look_clipped", lambda d: d["look"]["play"][0].__setitem__("clipped_pct", 1.5)),
                ("look_portrait_low", lambda d: d["look"]["portraits"][0].__setitem__("ratio", 1.1)),
                ("look_avatar_pan_px", lambda d: d["look"]["avatar_pan"].__setitem__("pixels", 500)),
                ("soft_moved_low", lambda d: d["soft_tissue"][0].__setitem__("moved_px", 50)),
                ("soft_visible_over_budget", lambda d: d["soft_tissue"][0].__setitem__("visible_px", 81)),
                ("soft_control_nonzero", lambda d: d["soft_tissue"][0].__setitem__("control_differing_px", 1)),
                ("soft_avatar_omitted", lambda d: d["soft_tissue"][0].pop("avatar_px")),
                ("pose_effect_low", lambda d: d["pose_effect_px"].__setitem__("blink", 20)),
                ("pose_effect_drop", lambda d: d["pose_effect_px"].pop("blink")),
            ]
            for label, mutate in detail_fail_cases:
                rc = copy.deepcopy(rb)
                mutate(rc)
                code, out, _ = run_cli(["--baseline", str(rb_path), "--candidate", str(write_json(root / f"rc_{label}.json", rc)), "--json"])
                self.assertEqual(code, cqr.EXIT_REGRESSION, f"{label}: {out}")

            # 3. Missing/null indexer keys exit 2 (never silently stringified to "None")
            bad_timing = copy.deepcopy(rb)
            bad_timing["timing"][0]["case"] = None
            code, _, _ = run_cli(
                ["--baseline", str(rb_path), "--candidate", str(write_json(root / "bad_t.json", bad_timing))]
            )
            self.assertEqual(code, cqr.EXIT_ERROR)

            bad_hole = copy.deepcopy(rb)
            bad_hole["holes"][0]["body"] = None
            code, _, _ = run_cli(
                ["--baseline", str(rb_path), "--candidate", str(write_json(root / "bad_h.json", bad_hole))]
            )
            self.assertEqual(code, cqr.EXIT_ERROR)

            # 4. --json-out refuses overwrite by default, succeeds with --overwrite
            out_file = root / "existing.json"
            out_file.write_text("keep-me\n", encoding="utf-8")
            code, _, err = run_cli(
                ["--baseline", str(rb_path), "--candidate", str(rb_path), "--json-out", str(out_file)]
            )
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("--json-out", err)
            self.assertEqual(out_file.read_text(encoding="utf-8"), "keep-me\n")

            code, _, err = run_cli(
                ["--baseline", str(rb_path), "--candidate", str(rb_path), "--json-out", str(out_file), "--overwrite"]
            )
            self.assertEqual(code, cqr.EXIT_PASS, err)
            self.assertEqual(json.loads(out_file.read_text(encoding="utf-8"))["status"], "pass")

    def test_look_limits_pin_all_keys_and_check_lamp_highlight(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            base = make_render_qa_report()
            base["look"].update(
                {
                    "limits": {
                        "clipped_pct": 1.0,
                        "near_black_pct": 15.0,
                        "face_contrast": 1.5,
                        "slide_m": 0.15,
                        "no_light": 0.002,
                        "base_drop_pct": 5.0,
                        "sparkle_pct": 0.1,
                        "badge_geometric_gap_px": 2.0,
                        "avatar_pan_px": 2000,
                    },
                    "lamp_highlight": [
                        {"time": "Midday", "weather": "Clear", "lamplight": 0.0005, "slide_m": None},
                        {"time": "Dusk", "weather": "Rain", "lamplight": 0.08, "slide_m": 0.32},
                    ],
                }
            )
            rb = write_json(root / "rb.json", base)

            # Identical passes
            code, out, err = run_cli(["--baseline", str(rb), "--candidate", str(rb)])
            self.assertEqual(code, cqr.EXIT_PASS, f"{out} {err}")

            # Relaxing slide_m, no_light (either direction), or badge_geometric_gap_px fails exit 1
            relax_cases = [
                ("slide_m_lower", lambda d: d["look"]["limits"].__setitem__("slide_m", 0.05), "slide_m"),
                ("no_light_higher", lambda d: d["look"]["limits"].__setitem__("no_light", 0.5), "no_light"),
                ("no_light_lower", lambda d: d["look"]["limits"].__setitem__("no_light", 0.0), "no_light"),
                (
                    "badge_gap_lower",
                    lambda d: d["look"]["limits"].__setitem__("badge_geometric_gap_px", 0.5),
                    "badge_geometric_gap_px",
                ),
            ]
            for label, mutate, expected_metric in relax_cases:
                cand = copy.deepcopy(base)
                mutate(cand)
                rc = write_json(root / f"rc_{label}.json", cand)
                code, out, _ = run_cli(["--baseline", str(rb), "--candidate", str(rc), "--json"])
                self.assertEqual(code, cqr.EXIT_REGRESSION, f"{label}: {out}")
                self.assertTrue(
                    any(r["metric"] == expected_metric for r in json.loads(out)["regressions"]),
                    f"{label}: expected {expected_metric} regression",
                )
                # With --allow-threshold-relaxation and passing measurements, warns and passes
                code_w, out_w, _ = run_cli(
                    ["--baseline", str(rb), "--candidate", str(rc), "--allow-threshold-relaxation", "--json"]
                )
                self.assertEqual(code_w, cqr.EXIT_PASS, f"{label} warn: {out_w}")
                self.assertTrue(any(w["metric"] == expected_metric for w in json.loads(out_w)["warnings"]))

            # Removing or failing lamp_highlight fails exit 1 (even if candidate relaxes limits + passes flag)
            lamp_fail_cases = [
                ("lamp_removed", lambda d: d["look"].pop("lamp_highlight")),
                ("lamp_null", lambda d: d["look"].__setitem__("lamp_highlight", None)),
                ("lamp_empty", lambda d: d["look"].__setitem__("lamp_highlight", [])),
                ("lamp_drop_dusk", lambda d: d["look"]["lamp_highlight"].pop()),
                (
                    "lamp_noon_lit",
                    lambda d: (
                        d["look"]["limits"].__setitem__("no_light", 0.5),
                        d["look"]["lamp_highlight"][0].__setitem__("lamplight", 0.05),
                    ),
                ),
                (
                    "lamp_dusk_dark",
                    lambda d: (
                        d["look"]["limits"].__setitem__("no_light", 0.0),
                        d["look"]["lamp_highlight"][1].__setitem__("lamplight", 0.001),
                    ),
                ),
                (
                    "lamp_dusk_slide_low",
                    lambda d: (
                        d["look"]["limits"].__setitem__("slide_m", 0.01),
                        d["look"]["lamp_highlight"][1].__setitem__("slide_m", 0.05),
                    ),
                ),
                (
                    "lamp_dusk_slide_null",
                    lambda d: d["look"]["lamp_highlight"][1].__setitem__("slide_m", None),
                ),
            ]
            for label, mutate in lamp_fail_cases:
                cand = copy.deepcopy(base)
                mutate(cand)
                rc = write_json(root / f"rc_{label}.json", cand)
                code, out, _ = run_cli(
                    ["--baseline", str(rb), "--candidate", str(rc), "--allow-threshold-relaxation", "--json"]
                )
                self.assertEqual(code, cqr.EXIT_REGRESSION, f"{label}: {out}")

    def test_soft_tissue_budget_allows_within_budget_and_fails_over_budget_reduction(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)

            # 1. Healthy run: 1 -> 2 within budget 200 (avatar_px=200_000, avatar_px_per_tie=1000) PASSES
            base_ok = make_render_qa_report()
            base_ok["avatar_px_per_tie"] = 1000
            base_ok["soft_tissue"][0].update(
                {
                    "avatar_px": 200_000,
                    "holes_px": 0,
                    "visible_px": 1,
                    "differing_px": 1,
                    "max_channel_delta": 1,
                    "control_differing_px": 0,
                }
            )
            cand_ok = copy.deepcopy(base_ok)
            cand_ok["soft_tissue"][0].update(
                {
                    "visible_px": 2,
                    "differing_px": 2,
                    "max_channel_delta": 2,
                }
            )
            code, out, err = run_cli(
                [
                    "--baseline",
                    str(write_json(root / "st_ok_b.json", base_ok)),
                    "--candidate",
                    str(write_json(root / "st_ok_c.json", cand_ok)),
                    "--json",
                ]
            )
            self.assertEqual(code, cqr.EXIT_PASS, f"{out} {err}")
            self.assertEqual(json.loads(out)["summary"]["regressions"], 0)

            # 2. Still over budget: 900 -> 800 against budget 200 is STILL a REGRESSION
            base_over = copy.deepcopy(base_ok)
            base_over["soft_tissue"][0]["visible_px"] = 900
            cand_over = copy.deepcopy(base_ok)
            cand_over["soft_tissue"][0]["visible_px"] = 800
            code, out, _ = run_cli(
                [
                    "--baseline",
                    str(write_json(root / "st_over_b.json", base_over)),
                    "--candidate",
                    str(write_json(root / "st_over_c.json", cand_over)),
                    "--json",
                ]
            )
            self.assertEqual(code, cqr.EXIT_REGRESSION, out)
            payload = json.loads(out)
            self.assertTrue(
                any(r["metric"] == "soft_tissue Face/prepass visible_px" for r in payload["regressions"])
            )

            # 3. Non-zero holes_px reduction 5 -> 4 is STILL a REGRESSION, while 5 -> 0 is IMPROVED
            base_holes = copy.deepcopy(base_ok)
            base_holes["soft_tissue"][0]["holes_px"] = 5
            cand_holes_still = copy.deepcopy(base_ok)
            cand_holes_still["soft_tissue"][0]["holes_px"] = 4
            code, out, _ = run_cli(
                [
                    "--baseline",
                    str(write_json(root / "st_hb.json", base_holes)),
                    "--candidate",
                    str(write_json(root / "st_hc.json", cand_holes_still)),
                    "--json",
                ]
            )
            self.assertEqual(code, cqr.EXIT_REGRESSION, out)

            cand_holes_fixed = copy.deepcopy(base_ok)
            cand_holes_fixed["soft_tissue"][0]["holes_px"] = 0
            code, out, _ = run_cli(
                [
                    "--baseline",
                    str(root / "st_hb.json"),
                    "--candidate",
                    str(write_json(root / "st_hfixed.json", cand_holes_fixed)),
                    "--json",
                ]
            )
            self.assertEqual(code, cqr.EXIT_PASS, out)
            self.assertGreaterEqual(json.loads(out)["summary"]["improved"], 1)


if __name__ == "__main__":
    unittest.main()
