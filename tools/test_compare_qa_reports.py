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
        "face_shade": [],
        "look": None,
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

            # Directory-to-directory comparison covers all three reports in one run.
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

            # Holdout schema identical pass.
            hold_base = write_json(root / "hold_b.json", make_qa_holdout_report())
            hold_cand = write_json(root / "hold_c.json", make_qa_holdout_report())
            code, out, _ = run_cli(["--baseline", str(hold_base), "--candidate", str(hold_cand)])
            self.assertEqual(code, cqr.EXIT_PASS)
            self.assertIn("qa-holdout", out)

    def test_blake3_replay_digest_drift_hard_fails(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            # 1. qa-suite digest drift
            base = make_qa_suite_report()
            cand = make_qa_suite_report()
            cand["replay_digest"] = DIGEST_B
            b_path = write_json(root / "suite_b.json", base)
            c_path = write_json(root / "suite_c.json", cand)
            code, out, _ = run_cli(["--baseline", str(b_path), "--candidate", str(c_path), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            payload = json.loads(out)
            self.assertEqual(payload["status"], "regression")
            self.assertTrue(
                any(r["category"] == "replay_digest" and r["delta"] == "DRIFT" for r in payload["regressions"])
            )

            # 2. motion-qa atlas_digest drift
            m_base = make_motion_qa_report()
            m_cand = make_motion_qa_report()
            m_cand["atlas_digest"] = DIGEST_C
            mb = write_json(root / "motion_b.json", m_base)
            mc = write_json(root / "motion_c.json", m_cand)
            code, out, _ = run_cli(["--baseline", str(mb), "--candidate", str(mc)])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            self.assertIn("DRIFT", out)
            self.assertIn("atlas_digest", out)

            # 3. motion-qa per-sample replay_digest drift (even with identical atlas_digest)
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
            # +15% p95 regression on Midday/Clear full (10.0 -> 11.5 ms)
            cand["timing"][0]["p95_ms"] = 11.5
            b_path = write_json(root / "render_b.json", base)
            c_path = write_json(root / "render_c.json", cand)

            # Default 10% threshold fails.
            code, out, _ = run_cli(["--baseline", str(b_path), "--candidate", str(c_path)])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            self.assertIn("+15.00%", out)
            self.assertIn("REGRESSION", out)

            # Raising threshold to 20% allows +15%.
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

            # +8% p50 regression passes default 10% but fails at 5%.
            cand_p50 = make_render_qa_report()
            cand_p50["timing"][0]["p50_ms"] = 8.64  # +8.0%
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

            # Crossing release 16.6 ms budget fails even under 10% delta.
            base_edge = make_render_qa_report()
            cand_edge = make_render_qa_report()
            base_edge["timing"][0]["p95_ms"] = 16.2
            cand_edge["timing"][0]["p95_ms"] = 16.9  # +4.3%, over 16.6 ms budget
            be = write_json(root / "render_be.json", base_edge)
            ce = write_json(root / "render_ce.json", cand_edge)
            code, out, _ = run_cli(["--baseline", str(be), "--candidate", str(ce)])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            self.assertIn("release budget", out)

    def test_foot_slide_crossed_layer_and_scalp_exposure_regressions(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            base = make_motion_qa_report()
            base["foot_slide_mm_per_m"] = 16.4
            b_path = write_json(root / "motion_b.json", base)

            # 1. Foot slide + leg continuity jump regression
            cand_slide = copy.deepcopy(base)
            cand_slide["foot_slide_mm_per_m"] = 22.0
            cand_slide["joint_continuity"]["session"]["peak_jump"]["legs"]["radps"] = 13.7
            c_slide = write_json(root / "motion_slide.json", cand_slide)
            code, out, _ = run_cli(["--baseline", str(b_path), "--candidate", str(c_slide), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            payload = json.loads(out)
            reg_metrics = {r["metric"] for r in payload["regressions"]}
            self.assertIn("foot_slide_mm_per_m", reg_metrics)
            self.assertIn("continuity.session.legs_jump", reg_metrics)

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
            self.assertTrue(
                any(r["category"] == "scalp_exposure" for r in payload["regressions"])
            )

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
            # Improved render-qa frame times
            r_base = make_render_qa_report()
            r_cand = make_render_qa_report()
            r_cand["timing"][0]["p50_ms"] = 6.4  # -20%
            r_cand["timing"][0]["p95_ms"] = 8.0  # -20%
            r_cand["scenes"][0]["visible_px"] = 0

            # Improved motion-qa foot slide, crossed layers, and scalp coverage
            m_base = make_motion_qa_report()
            m_base["foot_slide_mm_per_m"] = 25.6
            m_base["soft_tissue"]["layers"]["crossed"] = 2
            m_base["soft_tissue"]["layers"]["least_open_share"] = 0.40
            m_base["regional"]["cloth"]["min_layer_gap_mm"] = 0.8
            m_base["angles"][0]["scalp"]["exposed_vertices"] = 2
            m_base["angles"][0]["scalp"]["ratio"] = 0.99

            m_cand = copy.deepcopy(m_base)
            m_cand["foot_slide_mm_per_m"] = 16.4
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
            self.assertGreaterEqual(payload["summary"]["improved"], 7)

    def test_malformed_json_and_input_errors_exit_2(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            valid = write_json(root / "valid.json", make_qa_suite_report())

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
            nan_file.write_text('{"schema_version": 1, "mode": "render-qa", "timing": [{"p95_ms": NaN}]}', encoding="utf-8")
            render_valid = write_json(root / "render_valid.json", make_render_qa_report())
            code, _, err = run_cli(["--baseline", str(render_valid), "--candidate", str(nan_file)])
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("NaN", err)

            # 4. Unrecognized schema
            unknown = write_json(root / "unknown.json", {"hello": "world"})
            code, _, err = run_cli(["--baseline", str(valid), "--candidate", str(unknown)])
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("Unrecognized", err)

            # 5. Mismatched schemas (qa-suite vs render-qa)
            code, _, err = run_cli(["--baseline", str(valid), "--candidate", str(render_valid)])
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("mismatch", err.lower())

            # 6. Wrong field type (bool pretending to be float in Python)
            bad_type = make_render_qa_report()
            bad_type["timing"][0]["p95_ms"] = True
            bad_path = write_json(root / "bad_type.json", bad_type)
            code, _, err = run_cli(["--baseline", str(render_valid), "--candidate", str(bad_path)])
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("finite number", err)

            # 7. Missing file and empty directory
            code, _, err = run_cli(["--baseline", str(valid), "--candidate", str(root / "nope.json")])
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("does not exist", err)

            empty_a = root / "empty_a"
            empty_b = root / "empty_b"
            empty_a.mkdir()
            empty_b.mkdir()
            code, _, err = run_cli(["--baseline", str(empty_a), "--candidate", str(empty_b)])
            self.assertEqual(code, cqr.EXIT_ERROR)
            self.assertIn("No Elnath QA reports", err)

            # 8. Negative threshold rejected, with --json error payload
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
            err_payload = json.loads(out_json)
            self.assertEqual(err_payload["status"], "error")
            self.assertEqual(err_payload["exit_code"], cqr.EXIT_ERROR)

    def test_directory_missing_candidate_report_is_regression_and_mixed_file_dir_works(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            suite = make_qa_suite_report()
            render = make_render_qa_report()
            write_json(root / "base" / "qa_report.json", suite)
            write_json(root / "base" / "render_report.json", render)
            write_json(root / "cand" / "qa_report.json", suite)

            # Missing render_report.json in candidate directory -> regression (exit 1).
            code, out, _ = run_cli(
                ["--baseline", str(root / "base"), "--candidate", str(root / "cand")]
            )
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            self.assertIn("render_report.json", out)

            # File vs directory pairing matches by basename.
            code, out, _ = run_cli(
                [
                    "--baseline",
                    str(root / "base" / "qa_report.json"),
                    "--candidate",
                    str(root / "cand"),
                ]
            )
            self.assertEqual(code, cqr.EXIT_PASS)
            self.assertIn("**PASS** (exit 0)", out)

    def test_additional_qa_regressions_and_subprocess_exit_codes(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            # 1. Prepass holes and body_shade drop regression in render-qa
            r_base = make_render_qa_report()
            r_cand = make_render_qa_report()
            r_cand["holes"][0]["holes_px"] = 4
            r_cand["body_shade"]["drop_pct"] = 28.0
            rb = write_json(root / "rb.json", r_base)
            rc = write_json(root / "rc.json", r_cand)
            code, out, _ = run_cli(["--baseline", str(rb), "--candidate", str(rc), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            payload = json.loads(out)
            reg_metrics = {r["metric"] for r in payload["regressions"]}
            self.assertIn("holes neutral/0.0/Face", reg_metrics)
            self.assertIn("body_shade.drop_pct", reg_metrics)

            # 2. Motion-qa solver length error > 0.5 mm, skipped_ticks, and failure
            m_base = make_motion_qa_report()
            m_cand = make_motion_qa_report()
            m_cand["samples"][0]["solver"]["max_length_error_mm"] = 0.75
            m_cand["skipped_ticks"] = 2
            m_cand["failure"] = "motion capture interrupted"
            mb = write_json(root / "mb.json", m_base)
            mc = write_json(root / "mc.json", m_cand)
            code, out, _ = run_cli(["--baseline", str(mb), "--candidate", str(mc), "--json"])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            payload = json.loads(out)
            reg_metrics = {r["metric"] for r in payload["regressions"]}
            self.assertIn("solver.max_length_error_mm", reg_metrics)
            self.assertIn("skipped_ticks", reg_metrics)
            self.assertIn("failure", reg_metrics)

            # 3. Blank shot luminance regression in qa-suite
            q_base = make_qa_suite_report()
            q_cand = make_qa_suite_report()
            q_cand["shots"][0]["mean_luminance"] = 0.5
            qb = write_json(root / "qb.json", q_base)
            qc = write_json(root / "qc.json", q_cand)
            code, out, _ = run_cli(["--baseline", str(qb), "--candidate", str(qc)])
            self.assertEqual(code, cqr.EXIT_REGRESSION)
            self.assertIn("BLANK", out)

            # 4. Real CLI subprocess exit codes (0 pass, 1 regression, 2 error)
            script = Path(__file__).resolve().parent / "compare_qa_reports.py"
            res_pass = subprocess.run(
                [sys.executable, "-I", "-B", str(script), "--baseline", str(qb), "--candidate", str(qb)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res_pass.returncode, 0, res_pass.stderr)
            self.assertIn("**PASS** (exit 0)", res_pass.stdout)

            res_reg = subprocess.run(
                [sys.executable, "-I", "-B", str(script), "--baseline", str(qb), "--candidate", str(qc)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res_reg.returncode, 1, res_reg.stderr)
            self.assertIn("**REGRESSION** (exit 1)", res_reg.stdout)

            bad = root / "bad.json"
            bad.write_text("{bad", encoding="utf-8")
            res_err = subprocess.run(
                [sys.executable, "-I", "-B", str(script), "--baseline", str(qb), "--candidate", str(bad)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res_err.returncode, 2)
            self.assertIn("Malformed JSON", res_err.stderr)


if __name__ == "__main__":
    unittest.main()
