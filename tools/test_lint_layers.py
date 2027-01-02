"""Offline Sculta CLI contract tests. No executable or real avatar required."""

from contextlib import redirect_stderr, redirect_stdout
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import lint_layers
import validate_props
sys.path.pop(0)
REAL_WHICH = shutil.which


class LayerLint(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.body = self.root / "body.vrm"
        self.coat = self.root / "coat top.obj"
        for path in (self.body, self.coat):
            path.write_bytes(path.name.encode())
        self.which = self.enterContext(patch("shutil.which", return_value=str(self.root.parent / "bin" / "sculta.exe")))
        self.run_cli = self.enterContext(patch("subprocess.run"))

    def check_cli(self, *args):
        self.log = io.StringIO()
        with redirect_stdout(self.log), redirect_stderr(self.log):
            return lint_layers.main([str(self.root), *map(str, args)])

    def graph(self, *kinds):
        contacts = [dict(a=f"layer{a}", b=f"layer{b}", kind=kind)
                    for (a, b), kind in zip([(0, 1), (0, 2), (1, 2)], kinds)]
        self.run_cli.return_value = subprocess.CompletedProcess([], 0, json.dumps(dict(contacts=contacts)))

    def test_missing(self):
        self.which.return_value = None
        path = self.root / "result.json"
        self.assertEqual(self.check_cli("--json-out", path), 2)
        self.assertEqual(json.loads(path.read_text())["status"], "missing_binary")
        self.assertIn("SCULTA_BIN", self.log.getvalue())
        self.run_cli.assert_not_called()

    def test_clean_directory(self):
        (self.root / "hat.GLB").touch()
        self.graph("FlushContact", "Disjoint", "Disjoint")
        self.assertEqual(self.check_cli("--sculta-bin", "custom"), 0)
        self.which.assert_called_once()
        self.assertEqual(self.which.call_args.args, ("custom",))
        self.assertIn("path", self.which.call_args.kwargs)
        self.assertIn("CONTACT=1 NEAR_GAP=0 DISJOINT=2", self.log.getvalue())

    def test_single_file_has_no_pairs(self):
        self.graph()
        with redirect_stdout(io.StringIO()) as log:
            self.assertEqual(lint_layers.main([str(self.body)]), 0)
        self.assertIn("No pairs checked", log.getvalue())

    def test_strict_counts_all_distinct_pairs_including_disjoint(self):
        (self.root / "hat.glb").touch()
        self.graph("FlushContact", "Disjoint", "Disjoint")
        path = self.root / "scan.json"
        self.assertEqual(self.check_cli("--strict", "--expected-pairs", "3", "--json-out", path), 0)
        report = json.loads(path.read_text())
        self.assertEqual((report["checked_pairs"], report["expected_pairs"], report["pairs"]), (3, 3, []))

    def test_strict_rejects_single_layer_and_missing_directory_member(self):
        with redirect_stderr(io.StringIO()):
            self.assertEqual(lint_layers.main(["--strict", str(self.body), str(self.body)]), 2)
        self.assertEqual(self.check_cli("--expected-pairs", "3"), 2)
        self.assertIn("found 1", self.log.getvalue())
        self.run_cli.assert_not_called()

    def test_strict_rejects_empty_partial_and_repeated_pairs(self):
        (self.root / "hat.glb").touch()
        for n in (0, 2):
            self.graph(*(["Disjoint"] * n))
            self.assertEqual(self.check_cli("--strict"), 2)
            self.assertIn(f"checked {n} of 3 pairs", self.log.getvalue())
        self.graph("Disjoint", "Disjoint", "Disjoint")
        graph = json.loads(self.run_cli.return_value.stdout)
        graph["contacts"][2].update(a="layer1", b="layer0")
        self.run_cli.return_value.stdout = json.dumps(graph)
        self.assertEqual(self.check_cli("--strict"), 2)
        self.assertIn("duplicate pair", self.log.getvalue())

    def test_strict_cannot_skip_a_missing_tool(self):
        self.which.return_value = None
        self.assertEqual(self.check_cli("--strict"), 2)
        for options in (("--strict", "--check-installed"), ("--expected-pairs", "0")):
            with self.assertRaises(SystemExit) as stop:
                self.check_cli(*options)
            self.assertEqual(stop.exception.code, 2)

    def test_intersection(self):
        self.graph("Intersecting")
        self.assertEqual(self.check_cli(), 1)
        for word in ("BLOCK INTERSECTING", self.body.name, self.coat.name):
            self.assertIn(word, self.log.getvalue())
        self.assertEqual(self.check_cli("--no-fail-on-intersect"), 0)

    def test_gap(self):
        self.graph("NearGap")
        self.assertEqual(self.check_cli(), 0)
        self.assertIn("WARN NEAR_GAP", self.log.getvalue())
        self.assertEqual(self.check_cli("--fail-on-near-gap"), 1)

    def test_read_only(self):
        digest = hashlib.sha256(self.body.read_bytes()).digest()

        def inspect(command, **kwargs):
            self.assertEqual(command[1:4], ["lint", "--json", "--report-disjoint"])
            self.assertIn('layer0 = load("layer0.glb")', kwargs["input"])
            copy = Path(kwargs["cwd"]) / "layer0.glb"
            self.assertEqual(copy.read_bytes(), self.body.read_bytes())
            copy.write_bytes(b"changed")
            return subprocess.CompletedProcess(command, 0, '{"contacts":[{"a":"layer0","b":"layer1","kind":"CONTACT"}]}')

        self.run_cli.side_effect = inspect
        self.assertEqual(self.check_cli(), 0)
        with self.assertRaises(SystemExit) as refusal:
            self.check_cli("--json-out", self.body)
        self.assertEqual(refusal.exception.code, 2)
        self.assertEqual(hashlib.sha256(self.body.read_bytes()).digest(), digest)

    def test_incomplete_or_invalid_graph(self):
        for payload in ('{"contacts":[]}', 'invalid', '{"contacts":null}'):
            self.run_cli.return_value = subprocess.CompletedProcess([], 0, payload)
            self.assertEqual(self.check_cli(), 2)

    def test_process_error(self):
        self.run_cli.return_value = subprocess.CompletedProcess([], 1, "", "bad mesh")
        self.assertEqual(self.check_cli(), 2)
        self.assertIn("bad mesh", self.log.getvalue())

    def test_non_ascii_cp1252_stdout_preserves_report_and_exit_code(self):
        coat = self.root / "衣.glb"
        coat.write_bytes(b"glb")
        self.graph("NearGap")
        out_path = self.root / "report.json"
        raw = io.BytesIO()
        cp1252_out = io.TextIOWrapper(raw, encoding="cp1252", errors="strict")
        err_buf = io.StringIO()
        with redirect_stdout(cp1252_out), redirect_stderr(err_buf):
            code = lint_layers.main([str(self.body), str(coat), "--json-out", str(out_path)])
        cp1252_out.flush()
        self.assertEqual(code, 0)
        data = json.loads(out_path.read_text(encoding="utf-8"))
        self.assertEqual(data["status"], "warning")
        self.assertEqual(data["pairs"][0]["b"], str(coat))
        self.assertIn("WARN NEAR_GAP", raw.getvalue().decode("cp1252"))

    def test_non_list_contacts_and_unknown_kind_and_timeout(self):
        for payload in ('{"contacts":""}', '{"contacts":{}}'):
            self.run_cli.return_value = subprocess.CompletedProcess([], 0, payload)
            with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                self.assertEqual(lint_layers.main([str(self.body)]), 2)
        self.run_cli.return_value = subprocess.CompletedProcess(
            [], 0, '{"contacts":[{"a":"layer0","b":"layer1","kind":"Bogus"}]}'
        )
        self.assertEqual(self.check_cli(), 2)
        self.assertIn("Unknown contact kind Bogus", self.log.getvalue())
        self.run_cli.side_effect = subprocess.TimeoutExpired(["sculta"], 120)
        self.assertEqual(self.check_cli(), 2)
        self.assertIn("timed out", self.log.getvalue())

    def test_cwd_binary_rejected_without_path_separator(self):
        cwd_bin = str(Path.cwd() / "sculta.exe")
        self.which.return_value = cwd_bin
        self.assertEqual(self.check_cli(), 2)
        self.run_cli.assert_not_called()
        self.graph("FlushContact")
        self.assertEqual(self.check_cli("--sculta-bin", "./sculta.exe"), 0)

    def test_resolve_binary_strips_cwd_from_path_and_blocks_shadowing(self):
        fake_cwd = (self.root / "cwd").resolve()
        fake_bin = (self.root / "bin").resolve()
        fake_cwd.mkdir()
        fake_bin.mkdir()
        raw_path = os.pathsep.join(["", ".", str(fake_cwd), str(fake_bin)])
        self.which.reset_mock()
        self.which.return_value = str(fake_bin / "sculta.exe")
        with patch.object(Path, "cwd", return_value=fake_cwd), patch.dict(os.environ, {"PATH": raw_path}):
            found = lint_layers._resolve_binary("sculta")
        self.assertEqual(found, (fake_bin / "sculta.exe").absolute())
        self.which.assert_called_once_with("sculta", path=str(fake_bin))

        self.assertIs(lint_layers.resolve_non_cwd_binary, validate_props.resolve_non_cwd_binary)

        exe_name = "fake_sculta.cmd" if sys.platform == "win32" else "fake_sculta"
        cwd_exe = fake_cwd / exe_name
        bin_exe = fake_bin / exe_name
        cwd_exe.write_text("@echo bad\r\n" if sys.platform == "win32" else "#!/bin/sh\n", encoding="utf-8")
        if sys.platform != "win32":
            cwd_exe.chmod(0o755)
        old_cwd = Path.cwd()
        os.chdir(fake_cwd)
        try:
            with patch("shutil.which", new=REAL_WHICH), patch.dict(os.environ, {"PATH": raw_path}):
                self.assertIsNone(lint_layers._resolve_binary("fake_sculta"))
            bin_exe.write_text("@echo good\r\n" if sys.platform == "win32" else "#!/bin/sh\n", encoding="utf-8")
            if sys.platform != "win32":
                bin_exe.chmod(0o755)
            with patch("shutil.which", new=REAL_WHICH), patch.dict(os.environ, {"PATH": raw_path}):
                resolved = lint_layers._resolve_binary("fake_sculta")
            self.assertIsNotNone(resolved)
            self.assertEqual(resolved.resolve(), bin_exe.resolve())
        finally:
            os.chdir(old_cwd)

    def test_check_installed_skips_cleanly_without_the_tool(self):
        self.which.return_value = None
        path = self.root / "skip.json"
        self.assertEqual(self.check_cli("--check-installed", "--json-out", path), 0)
        self.assertEqual(json.loads(path.read_text())["status"], "skipped")
        for word in ("SKIPPED", "SCULTA_BIN", "GPL-3.0", "github.com/wrong-nebula/sculta"):
            self.assertIn(word, self.log.getvalue())
        with redirect_stdout(io.StringIO()) as log:
            self.assertEqual(lint_layers.main(["--check-installed"]), 0)
        self.assertIn("SKIPPED", log.getvalue())
        self.run_cli.assert_not_called()

    def test_check_installed_with_the_tool_probes_or_lints(self):
        with redirect_stdout(io.StringIO()) as log:
            self.assertEqual(lint_layers.main(["--check-installed"]), 0)
        self.assertIn("INSTALLED", log.getvalue())
        self.run_cli.assert_not_called()
        self.graph("Intersecting")
        self.assertEqual(self.check_cli("--check-installed"), 1)

    def test_write_and_export_flags_are_refused(self):
        for flag in ("-o", "--out=x.glb", "--write", "--export", "--fix", "--render"):
            with self.subTest(flag), self.assertRaises(SystemExit) as refusal:
                self.check_cli(flag)
            self.assertEqual(refusal.exception.code, 2)
            self.assertIn("read-only", self.log.getvalue())
        for args in ([], ["--unknown"]):
            with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as refusal:
                lint_layers.main(args)
            self.assertEqual(refusal.exception.code, 2)
        self.run_cli.assert_not_called()

    def test_gltf_explicitly_rejected_with_clear_message(self):
        gltf_file = self.root / "layer.gltf"
        gltf_file.write_text('{"asset":{"version":"2.0"}}', encoding="utf-8")
        log = io.StringIO()
        with redirect_stdout(log), redirect_stderr(log):
            code = lint_layers.main([str(gltf_file)])
        self.assertEqual(code, 2)
        self.assertIn(".gltf is unsupported", log.getvalue())
        self.run_cli.assert_not_called()

        only_gltf = self.root / "only_gltf"
        only_gltf.mkdir()
        (only_gltf / "coat.gltf").write_text('{"asset":{"version":"2.0"}}', encoding="utf-8")
        log2 = io.StringIO()
        with redirect_stdout(log2), redirect_stderr(log2):
            code2 = lint_layers.main([str(only_gltf)])
        self.assertEqual(code2, 2)
        self.assertIn(".gltf is unsupported", log2.getvalue())

    def test_symlink_layer_rejected(self):
        with patch.object(Path, "is_symlink", autospec=True, side_effect=lambda p: p == self.body):
            self.assertEqual(self.check_cli(), 2)
        self.assertIn("symlink", self.log.getvalue())
        self.run_cli.assert_not_called()

        sym = self.root / "link.glb"
        try:
            os.symlink(self.body, sym)
        except OSError:
            return
        log = io.StringIO()
        with redirect_stdout(log), redirect_stderr(log):
            code = lint_layers.main([str(sym)])
        self.assertEqual(code, 2)
        self.assertIn("symlink", log.getvalue())
        self.run_cli.assert_not_called()

    def test_oversized_layer_rejected_before_sculta_runs(self):
        with patch.object(lint_layers, "MAX_FILE_BYTES", 4):
            self.assertEqual(self.check_cli(), 2)
        self.assertIn("exceeds 4 byte limit", self.log.getvalue())
        self.run_cli.assert_not_called()

    def test_sculta_stdout_rejects_duplicate_json_keys_and_nan(self):
        for payload in ('{"contacts":[],"contacts":[]}', '{"contacts":NaN}'):
            with self.subTest(payload=payload):
                self.run_cli.return_value = subprocess.CompletedProcess([], 0, payload)
                self.assertEqual(self.check_cli(), 2)


if __name__ == "__main__":
    unittest.main()
