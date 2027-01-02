"""Unit tests for tools/compare_motion.py."""

from __future__ import annotations

import copy
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import compare_motion as cm


def make_capture(enabled: bool) -> dict:
    traces = {
        str(tick): {
            "anchors": [],
            "rotations": [],
            "flex_mm": [],
            "gpu": [[], [0.0, 0.0, 0.0]],
            "contacts": {"hits": list(range(1, 7)) if enabled else [0] * 6},
            "gpu_gap_mm": 1.0 if enabled else -7.0,
            "gpu_inward_mm": 9.0 if enabled else -1.0,
        }
        for tick in range(cm.FIRST_TICK, cm.LAST_TICK_EXCLUSIVE)
    }
    regional = {
        "table_sha256": "a" * 64,
        "manifest_sha256": "b" * 64,
        "traces": traces,
        "minimum_body_gpu_gap_mm": 1.0,
        "unverified_sweeps": 0,
        "pair_hits": [cm.SAMPLE_COUNT * i for i in range(1, 7)] if enabled else [0] * 6,
        "cloth": None,
    }
    return {
        "failure": None,
        "secondary": "xpbd",
        "regional_contacts": enabled,
        "seed": 42,
        "build_sha": "abcdef12",
        "avatar_sha256": "c" * 64,
        "build_dirty": False,
        "render_hz": 60,
        "samples": [
            {"tick": tick, "replay_digest": f"digest-{tick}"}
            for tick in range(cm.FIRST_TICK, cm.LAST_TICK_EXCLUSIVE)
        ],
        "atlas_digest": "d" * 64,
        "skipped_ticks": 0,
        "regional": regional,
    }


def write_motion_dir(folder: Path, payload: dict) -> Path:
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "motion_report.json").write_text(json.dumps(payload), encoding="utf-8")
    return folder


class CompareMotionTests(unittest.TestCase):
    def test_valid_paired_capture_passes_and_returns_probe_depths(self) -> None:
        on, off = make_capture(True), make_capture(False)
        result = cm.compare(on, off)
        self.assertEqual(set(result.keys()), set(cm.INDENT_CHECK_TICKS))
        for tick in cm.INDENT_CHECK_TICKS:
            self.assertEqual(result[tick]["indent_mm"], 10.0)
            self.assertEqual(result[tick]["opposite_mm"], 0.0)

    def test_non_finite_and_invalid_numeric_values_rejected(self) -> None:
        for bad in (float("inf"), float("-inf"), float("nan"), True, "1.0", None):
            with self.subTest(field="minimum_body_gpu_gap_mm", bad=bad):
                on, off = make_capture(True), make_capture(False)
                on["regional"]["minimum_body_gpu_gap_mm"] = bad
                with self.assertRaisesRegex(ValueError, "unresolved surface contact"):
                    cm.compare(on, off)

            with self.subTest(field="gpu_gap_mm", bad=bad):
                on, off = make_capture(True), make_capture(False)
                on["regional"]["traces"]["680"]["gpu_gap_mm"] = bad
                with self.assertRaisesRegex(ValueError, "controlled probe penetration at 680"):
                    cm.compare(on, off)

            with self.subTest(field="gpu_inward_mm", bad=bad):
                on, off = make_capture(True), make_capture(False)
                on["regional"]["traces"]["680"]["gpu_inward_mm"] = bad
                with self.assertRaisesRegex(ValueError, "indentation or opposite patch at 680"):
                    cm.compare(on, off)

            with self.subTest(field="gpu_opposite_vec3", bad=bad):
                on, off = make_capture(True), make_capture(False)
                on["regional"]["traces"]["720"]["gpu"][1] = [bad, 0.0, 0.0]
                with self.assertRaisesRegex(ValueError, "indentation or opposite patch at 720"):
                    cm.compare(on, off)

    def test_empty_or_whitespace_digests_rejected(self) -> None:
        for bad in ("", "   ", None, 123):
            with self.subTest(field="table_sha256", bad=bad):
                on, off = make_capture(True), make_capture(False)
                on["regional"]["table_sha256"] = bad
                off["regional"]["table_sha256"] = bad
                with self.assertRaisesRegex(ValueError, "sidecar mismatch"):
                    cm.compare(on, off)

            with self.subTest(field="manifest_sha256", bad=bad):
                on, off = make_capture(True), make_capture(False)
                on["regional"]["manifest_sha256"] = bad
                off["regional"]["manifest_sha256"] = bad
                with self.assertRaisesRegex(ValueError, "manifest mismatch"):
                    cm.compare(on, off)

        for field in ("build_sha", "avatar_sha256", "atlas_digest"):
            with self.subTest(field=field):
                on, off = make_capture(True), make_capture(False)
                on[field] = ""
                off[field] = ""
                with self.assertRaisesRegex(ValueError, f"{field} mismatch"):
                    cm.compare(on, off)

    def test_disabled_regional_contacts_rejects_nonzero_hits(self) -> None:
        on, off = make_capture(True), make_capture(False)
        for trace in off["regional"]["traces"].values():
            trace["contacts"]["hits"] = [1] * cm.CONTACT_PAIRS
        off["regional"]["pair_hits"] = [cm.SAMPLE_COUNT] * cm.CONTACT_PAIRS
        with self.assertRaisesRegex(ValueError, "unexpected contact hits"):
            cm.compare(on, off)

    def test_short_probe_and_opposite_patch_failures(self) -> None:
        on, off = make_capture(True), make_capture(False)
        on["regional"]["traces"]["720"]["gpu_inward_mm"] = 5.5  # depth = 6.5 < 7
        with self.assertRaisesRegex(ValueError, "indentation or opposite patch at 720"):
            cm.compare(on, off)

        on, off = make_capture(True), make_capture(False)
        on["regional"]["traces"]["760"]["gpu"][1] = [0.0025, 0.0, 0.0]  # 2.5 mm >= 2 mm
        with self.assertRaisesRegex(ValueError, "indentation or opposite patch at 760"):
            cm.compare(on, off)

        on, off = make_capture(True), make_capture(False)
        on["regional"]["traces"]["660"]["gpu_gap_mm"] = -0.01
        with self.assertRaisesRegex(ValueError, "controlled probe penetration at 660"):
            cm.compare(on, off)

        on, off = make_capture(True), make_capture(False)
        on["regional"]["traces"].pop("1320")
        with self.assertRaisesRegex(ValueError, "incomplete contact traces"):
            cm.compare(on, off)

    def test_cli_pass_and_clean_errors_without_traceback(self) -> None:
        script = Path(__file__).resolve().parent / "compare_motion.py"
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            on_dir = write_motion_dir(root / "on", make_capture(True))
            off_dir = write_motion_dir(root / "off", make_capture(False))

            res_ok = subprocess.run(
                [sys.executable, "-I", "-B", str(script), str(on_dir), str(off_dir)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res_ok.returncode, 0, res_ok.stderr)
            parsed = json.loads(res_ok.stdout)
            self.assertEqual(parsed["680"]["indent_mm"], 10.0)

            # Non-zero off hits exits 2 cleanly with no traceback
            bad_off = make_capture(False)
            for trace in bad_off["regional"]["traces"].values():
                trace["contacts"]["hits"] = [1] * cm.CONTACT_PAIRS
            bad_off["regional"]["pair_hits"] = [cm.SAMPLE_COUNT] * cm.CONTACT_PAIRS
            bad_off_dir = write_motion_dir(root / "bad_off", bad_off)
            res_fail = subprocess.run(
                [sys.executable, "-I", "-B", str(script), str(on_dir), str(bad_off_dir)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res_fail.returncode, 2)
            self.assertIn("Error:", res_fail.stderr)
            self.assertNotIn("Traceback", res_fail.stderr)

            # Duplicate JSON key rejected cleanly (exit 2, no traceback)
            dup_dir = root / "dup"
            dup_dir.mkdir()
            (dup_dir / "motion_report.json").write_text('{"failure": "bad", "failure": null}', encoding="utf-8")
            res_dup = subprocess.run(
                [sys.executable, "-I", "-B", str(script), str(dup_dir), str(off_dir)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res_dup.returncode, 2)
            self.assertIn("duplicate JSON object key", res_dup.stderr)
            self.assertNotIn("Traceback", res_dup.stderr)

            # NaN rejected cleanly (exit 2, no traceback)
            nan_dir = root / "nan"
            nan_dir.mkdir()
            (nan_dir / "motion_report.json").write_text('{"failure": null, "x": NaN}', encoding="utf-8")
            res_nan = subprocess.run(
                [sys.executable, "-I", "-B", str(script), str(nan_dir), str(off_dir)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res_nan.returncode, 2)
            self.assertIn("NaN", res_nan.stderr)
            self.assertNotIn("Traceback", res_nan.stderr)

            # Symlink rejected cleanly via load_report
            with patch.object(Path, "is_symlink", return_value=True):
                with self.assertRaisesRegex(ValueError, "symlink"):
                    cm.load_report(on_dir)

    def test_malformed_regional_and_deep_json_exit_2_without_traceback(self) -> None:
        script = Path(__file__).resolve().parent / "compare_motion.py"
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            off_dir = write_motion_dir(root / "off", make_capture(False))

            # "regional": null and "regional": [] must fail cleanly (ValueError / exit 2, no AttributeError)
            for label, bad_regional in (("regional_null", None), ("regional_list", [])):
                bad_on = make_capture(True)
                bad_on["regional"] = bad_regional
                with self.subTest(case=label):
                    with self.assertRaisesRegex(ValueError, "regional"):
                        cm.compare(bad_on, make_capture(False))
                    bad_dir = write_motion_dir(root / label, bad_on)
                    res = subprocess.run(
                        [sys.executable, "-I", "-B", str(script), str(bad_dir), str(off_dir)],
                        capture_output=True,
                        text=True,
                        check=False,
                    )
                    self.assertEqual(res.returncode, 2, res.stderr)
                    self.assertIn("Error:", res.stderr)
                    self.assertNotIn("Traceback", res.stderr)
                    self.assertNotIn("AttributeError", res.stderr)

            # Deeply nested JSON (RecursionError) must fail cleanly (ValueError / exit 2, no traceback)
            deep_dir = root / "deep"
            deep_dir.mkdir()
            (deep_dir / "motion_report.json").write_text(
                '{"a":' * 1500 + "{}" + "}" * 1500, encoding="utf-8"
            )
            res_deep = subprocess.run(
                [sys.executable, "-I", "-B", str(script), str(deep_dir), str(off_dir)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res_deep.returncode, 2, res_deep.stderr)
            self.assertIn("Error:", res_deep.stderr)
            self.assertNotIn("Traceback", res_deep.stderr)

            with patch("compare_motion.json.loads", side_effect=RecursionError("max depth")):
                with self.assertRaisesRegex(ValueError, "malformed JSON"):
                    cm.load_report(off_dir)


if __name__ == "__main__":
    unittest.main()
