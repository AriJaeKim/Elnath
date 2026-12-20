"""Offline Sculta CLI contract tests. No executable or real avatar required."""

from contextlib import redirect_stderr, redirect_stdout
import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import lint_layers
sys.path.pop(0)


class LayerLint(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.body = self.root / "body.vrm"
        self.coat = self.root / "coat top.obj"
        for path in (self.body, self.coat):
            path.write_bytes(path.name.encode())
        self.which = self.enterContext(patch("shutil.which", return_value="sculta"))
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
        self.which.assert_called_once_with("custom")
        self.assertIn("CONTACT=1 NEAR_GAP=0 DISJOINT=2", self.log.getvalue())

    def test_single_file_has_no_pairs(self):
        self.graph()
        with redirect_stdout(io.StringIO()) as log:
            self.assertEqual(lint_layers.main([str(self.body)]), 0)
        self.assertIn("No pairs checked", log.getvalue())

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
        self.assertEqual(self.check_cli("--json-out", self.body), 2)
        self.assertEqual(hashlib.sha256(self.body.read_bytes()).digest(), digest)

    def test_incomplete_or_invalid_graph(self):
        for payload in ('{"contacts":[]}', 'invalid', '{"contacts":null}'):
            self.run_cli.return_value = subprocess.CompletedProcess([], 0, payload)
            self.assertEqual(self.check_cli(), 2)

    def test_process_error(self):
        self.run_cli.return_value = subprocess.CompletedProcess([], 1, "", "bad mesh")
        self.assertEqual(self.check_cli(), 2)
        self.assertIn("bad mesh", self.log.getvalue())


if __name__ == "__main__":
    unittest.main()
