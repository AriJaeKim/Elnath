"""Offline tests. Only the production CLI needs a populated Cargo cache."""

import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import audit_provenance as audit


def cargo_metadata(packages, workspace_members=None, deps=None):
    """Build a valid Cargo metadata fixture with workspace_members and resolve.nodes."""
    normalized = []
    for i, pkg in enumerate(packages):
        item = dict(pkg)
        item.setdefault("id", item.get("name") or f"pkg-{i}")
        normalized.append(item)
    deps = deps or {}
    ids = [pkg["id"] for pkg in normalized]
    return {
        "packages": normalized,
        "workspace_members": list(workspace_members) if workspace_members is not None else [ids[0]],
        "resolve": {
            "nodes": [{"id": pkg_id, "dependencies": list(deps.get(pkg_id, []))} for pkg_id in ids]
        },
    }


class LicenseTests(unittest.TestCase):
    def test_choices_and_requirements(self):
        for expression in ("MIT OR GPL-3.0", "GPL-3.0 OR MIT", "MIT/Apache-2.0",
                           "Apache-2.0 / MIT", "MIT AND Apache-2.0"):
            with self.subTest(expression=expression):
                self.assertTrue(audit.approved(expression))
        for expression in ("MIT AND GPL-3.0", "GPL-3.0-only", "CC-BY-NC-4.0",
                           "MPL-2.0", "BUSL-1.1", "LicenseRef-custom", None, ""):
            with self.subTest(expression=expression):
                self.assertFalse(audit.approved(expression))

    def test_precedence_and_groups(self):
        self.assertTrue(audit.approved("(MIT OR Apache-2.0) AND Unicode-3.0"))
        self.assertTrue(audit.approved("MIT OR (GPL-3.0 AND (ISC OR Zlib))"))
        self.assertTrue(audit.approved("MIT OR Apache-2.0 AND GPL-3.0"))
        self.assertFalse(audit.approved("(MIT OR Apache-2.0) AND GPL-3.0"))

    def test_with_binds_to_one_license(self):
        self.assertTrue(audit.approved("Apache-2.0 WITH LLVM-exception"))
        self.assertFalse(audit.approved("MIT WITH LLVM-exception"))
        self.assertFalse(audit.approved("Apache-2.0 WITH unknown"))
        self.assertFalse(audit.approved("(MIT OR Apache-2.0) WITH LLVM-exception"))

    def test_malformed_even_after_passing_choice(self):
        for expression in ("MIT OR", "MIT AND", "MIT OR ()", "MIT OR (GPL",
                           "MIT)", "MIT WITH", "MIT MIT", "MIT OR AND ISC",
                           "MIT OR ISC WITH", "MIT//ISC", "MIT OR %", "MIT//"):
            with self.subTest(expression=expression):
                self.assertFalse(audit.approved(expression))

    def test_missing_and_file_only(self):
        for fields in ({}, {"license": None}, {"license_file": "LICENSE"},
                       {"license": "MIT", "license_file": "COPYING"}):
            errors = []
            audit.audit_crates(cargo_metadata([{"name": "fixture", **fields}]), errors)
            self.assertTrue(errors)

    def test_requires_resolve_and_workspace_members(self):
        pkg = {"id": "game", "name": "game", "license": "ISC"}
        for bad in (
            {"packages": [pkg]},
            {"packages": [pkg], "workspace_members": ["game"], "resolve": None},
            {"packages": [pkg], "workspace_members": None, "resolve": {"nodes": []}},
            {"packages": [pkg], "workspace_members": ["game"], "resolve": []},
            {"packages": [pkg], "workspace_members": "game", "resolve": {"nodes": []}},
        ):
            with self.subTest(bad=bad):
                with self.assertRaisesRegex(ValueError, "resolve"):
                    audit.audit_crates(bad, [])

    def test_direct_and_transitive(self):
        metadata = {
            "packages": [{"id": name, "name": name, "license": license_id, "license_file": None}
                         for name, license_id in [
                             ("game", "MIT"),
                             ("dep", "PostgreSQL"),
                             ("sub", "ISC"),
                             ("pgsub", "PostgreSQL"),
                         ]],
            "workspace_members": ["game"],
            "resolve": {"nodes": [{"id": "game", "dependencies": ["dep"]},
                                  {"id": "dep", "dependencies": ["sub", "pgsub"]},
                                  {"id": "sub", "dependencies": []},
                                  {"id": "pgsub", "dependencies": []}]},
        }
        errors = []
        _, _, _, graph_checked = audit.audit_crates(metadata, errors)
        self.assertTrue(graph_checked)
        self.assertEqual(errors, [])
        metadata["resolve"]["nodes"][0]["dependencies"].append("sub")
        audit.audit_crates(metadata, errors)
        self.assertIn("sub", errors[0])
        metadata["packages"].pop()
        with self.assertRaises(ValueError):
            audit.audit_crates(metadata, [])

    def test_mpl_only_on_inactive_optional_chain(self):
        names = ["lightyear@0.31.0", "lightyear_inputs_leafwing@0.31.0",
                 "leafwing-input-manager@0.22.0", "dyn-eq@0.1.4"]
        ids = ["game"] + ["registry+https://github.com/rust-lang/crates.io-index#" + n
                          for n in names]
        nodes = [{"id": key, "dependencies": ids[i+1:i+2], "features": []}
                 for i, key in enumerate(ids)]
        packages = [{"id": key, "name": "test", "license": "MIT"} for key in ids]
        packages[-1].update(name="dyn-eq", version="0.1.4", license="MPL-2.0")
        metadata = {"packages": packages, "workspace_members": ["game"],
                    "resolve": {"nodes": nodes}}
        errors = []
        self.assertEqual(audit.audit_crates(metadata, errors)[2], ["dyn-eq 0.1.4"])
        self.assertEqual(errors, [])
        nodes[1]["features"] = ["leafwing"]
        audit.audit_crates(metadata, errors)
        self.assertIn("MPL-2.0", errors.pop())
        nodes[1]["features"] = []
        nodes[0]["dependencies"].append(ids[-1])
        audit.audit_crates(metadata, errors)
        self.assertIn("MPL-2.0", errors.pop())


class AssetTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        (self.root / "assets").mkdir()
        self.manifest = self.root / audit.MANIFEST
        self.name = "assets/dialogue.ftl"
        (self.root / self.name).write_bytes(b"hello")
        self.record = {"sha256": hashlib.sha256(b"hello").hexdigest(), "license": "MIT",
                       "author": "Artist", "origin": "Test"}
        self.manifest.write_text("{}", encoding="utf-8")
        audit.run(self.root, "git", "init", "-q")
        audit.run(self.root, "git", "add", "assets")

    def check_records(self, records):
        self.manifest.write_text(json.dumps(records), encoding="utf-8")
        errors = []
        audit.audit_assets(self.root, errors)
        return "\n".join(errors)

    def test_missing_and_stale(self):
        errors = self.check_records({"assets/old.ftl": self.record})
        self.assertIn("missing manifest entry", errors)
        self.assertIn("stale manifest entry", errors)

    def test_changed_or_deleted(self):
        path = self.root / self.name
        path.write_bytes(b"changed")
        self.assertIn("SHA-256 mismatch", self.check_records({self.name: self.record}))
        path.unlink()
        self.assertIn("missing", self.check_records({self.name: self.record}))

    def test_asset_licenses(self):
        for license_id in ("MIT", "Apache-2.0", "CC0-1.0"):
            self.record["license"] = license_id
            self.assertEqual(self.check_records({self.name: self.record}), "")
        for license_id in ("Zlib", "MIT OR Apache-2.0", "CC-BY-NC-4.0"):
            self.record["license"] = license_id
            self.assertIn("unapproved", self.check_records({self.name: self.record}))

    def test_unknown_or_invalid_fields(self):
        for change, message in [({"extra": True}, "unknown fields"), ({"author": ""}, "invalid"),
                                ({"origin": []}, "invalid"), ({"generator": "../x"}, "generator")]:
            self.assertIn(message, self.check_records({self.name: self.record | change}))

    def test_duplicate_json_keys(self):
        for raw in ('{"a": {}, "a": {}}', '{"a": {"license":"MIT","license":"ISC"}}'):
            self.manifest.write_text(raw, encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "duplicate JSON key"):
                audit.audit_assets(self.root, [])

    def test_cli_asset_failure(self):
        script = self.root / "tools" / "audit_provenance.py"
        script.parent.mkdir()
        script.write_bytes(Path(audit.__file__).read_bytes())
        fixture = self.root / "metadata.json"
        fixture.write_text(
            json.dumps(cargo_metadata([{"name": "ok", "license": "MIT"}])),
            encoding="utf-8",
        )
        result = subprocess.run(
            [sys.executable, "-I", "-B", script, "--metadata-json", fixture],
            capture_output=True, text=True,
        )
        self.assertEqual(result.returncode, 1)
        report = json.loads(result.stdout)
        self.assertEqual(report["status"], "fail")
        self.assertEqual(report["errors"], [f"{self.name}: missing manifest entry"])

    def test_tracked_media_outside_assets(self):
        (self.root / "art.PNG").write_bytes(b"hello")
        self.assertEqual(self.check_records({self.name: self.record}), "")
        audit.run(self.root, "git", "add", "art.PNG")
        self.assertIn("art.PNG", self.check_records({self.name: self.record}))
        self.assertEqual(self.check_records({self.name: self.record, "art.PNG": self.record}), "")

    def test_untracked_and_ignored_assets(self):
        (self.root / ".gitignore").write_text("assets/private.png\n", encoding="utf-8")
        (self.root / "assets" / "private.png").write_bytes(b"private")
        self.assertIn("untracked asset", self.check_records({self.name: self.record}))
        (self.root / "assets" / "private.png").unlink()
        self.assertEqual(self.check_records({self.name: self.record}), "")
        (self.root / "assets" / "stray.png").write_bytes(b"stray")
        self.assertIn("untracked asset", self.check_records({self.name: self.record}))

    def test_untracked_generator_on_disk_rejected(self):
        gen = self.root / "tools" / "gen.py"
        gen.parent.mkdir(exist_ok=True)
        gen.write_text("# untracked\n", encoding="utf-8")
        self.assertIn("generator", self.check_records({self.name: self.record | {"generator": "tools/gen.py"}}))

    def test_crlf_normalization_case_insensitive_suffix(self):
        records = {self.name: self.record}
        for name in ("assets/NOTES.MD", "assets/diagram.SVG", "assets/prop.gltf", "assets/PROP2.GLTF"):
            (self.root / name).write_bytes(b"line1\r\nline2\r\n")
            audit.run(self.root, "git", "add", name)
            records[name] = dict(self.record, sha256=hashlib.sha256(b"line1\nline2\n").hexdigest())
        self.assertEqual(self.check_records(records), "")

    def test_unresolved_root_path_is_resolved(self):
        gen = self.root / "tools" / "gen.py"
        gen.parent.mkdir(exist_ok=True)
        gen.write_text("# tracked\n", encoding="utf-8")
        audit.run(self.root, "git", "add", "tools/gen.py")
        record = self.record | {"generator": "tools/gen.py"}
        self.manifest.write_text(json.dumps({self.name: record}), encoding="utf-8")
        unresolved = self.root / "assets" / ".."
        for candidate in (unresolved, str(unresolved)):
            with self.subTest(root=candidate):
                errors = []
                count = audit.audit_assets(candidate, errors)
                self.assertEqual(errors, [])
                self.assertEqual(count, 1)


class RepositoryTests(unittest.TestCase):
    def test_bundled_generators(self):
        records = json.loads((audit.ROOT / audit.MANIFEST).read_text(encoding="utf-8"))
        for filename in ("traveler.vrm", "traveler-layered.vrm", "traveler.vrma"):
            self.assertEqual(records[f"assets/avatars/{filename}"]["generator"],
                             "tools/generate_traveler.py")
        for name in ("region", "clock", "resident", "controls"):
            self.assertEqual(records[f"assets/textures/{name}.png"]["generator"],
                             "tools/generate_hud.py")
        for name in ("meadow", "plaster", "stone", "timber", "roof", "leaves", "water",
                     "face", "shift", "iris", "hair", "ring", "cloth", "coat", "gloss"):
            self.assertEqual(records[f"assets/textures/{name}.png"]["generator"],
                             "tools/generate_textures.py")

    def test_real_assets(self):
        errors = []
        count = audit.audit_assets(audit.ROOT, errors)
        self.assertEqual(errors, [])
        self.assertGreaterEqual(count, 26)

    def run_cli(self, raw, code):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "metadata.json"
            if raw is not None:
                path.write_text(raw, encoding="utf-8")
            result = subprocess.run(
                [sys.executable, "-I", "-B", audit.__file__, "--metadata-json", str(path)],
                cwd=directory, capture_output=True, text=True,
            )
        self.assertEqual(result.returncode, code, result)
        self.assertEqual(result.stderr, "")
        report = json.loads(result.stdout)
        self.assertEqual(report["status"], "fail" if code else "pass")
        self.assertEqual(bool(report["errors"]), bool(code))
        self.assertGreaterEqual(report["audited_assets"], 26)
        return report

    def test_cli_pass(self):
        packages = [{"name": str(i), "license": expr}
                    for i, expr in enumerate(["MIT", "MIT", "MIT OR GPL-3.0"])]
        report = self.run_cli(json.dumps(cargo_metadata(packages)), 0)
        self.assertEqual(report["audited_crates"], 3)
        self.assertEqual(report["unique_spdx_expressions"], 2)
        self.assertTrue(report["graph_checked"])

    def test_cli_license_failure(self):
        raw = json.dumps(cargo_metadata([{"name": "bad", "license": "MIT AND GPL-3.0"}]))
        report = self.run_cli(raw, 1)
        self.assertIn("bad", report["errors"][0])

    def test_cli_io_and_schema_failures(self):
        for raw in (
            None,
            "{",
            "{}",
            '{"packages":[]}',
            '{"packages":[null]}',
            '{"packages":[{"id":"a","name":"a","license":"MIT"}]}',
            '{"packages":[{"id":"a","name":"a","license":"MIT"}],"workspace_members":["a"],"resolve":null}',
        ):
            with self.subTest(raw=raw):
                self.run_cli(raw, 1)


if __name__ == "__main__":
    unittest.main()
