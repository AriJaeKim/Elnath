"""Offline tests for validate_props.py with generated models and the bundled avatars."""
from contextlib import redirect_stderr, redirect_stdout
import copy
import hashlib
import io
import json
from pathlib import Path
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import validate_props as props
sys.path.pop(0)

ROOT = Path(__file__).resolve().parents[1]
AVATARS = ROOT / "assets" / "avatars"
TRIANGLE = (0, 0, 0, 1, 0, 0, 0, 1, 0)


def model(positions=TRIANGLE):
    """A one-triangle document and its binary chunk."""
    binary = struct.pack("<9f", *positions)
    return {
        "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0, "rotation": [0, 0, 0, 1]}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "material": 0}]}],
        "materials": [{"pbrMetallicRoughness": {"baseColorFactor": [1, 1, 1, 1]}}],
        "accessors": [{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
                       "min": [0, 0, 0], "max": [1, 1, 0]}],
        "bufferViews": [{"buffer": 0, "byteLength": len(binary)}],
        "buffers": [{"byteLength": len(binary)}],
    }, binary


def avatar():
    document, binary = model()
    names = props.REQUIRED_BONES
    document["nodes"][0] |= {"skin": 0}
    document["nodes"] += [{} for _ in names]
    document["skins"] = [{"joints": list(range(1, len(names) + 1))}]
    document["extensionsUsed"] = ["VRMC_vrm"]
    document["extensions"] = {"VRMC_vrm": {
        "specVersion": "1.0",
        "meta": {"name": "Test", "authors": ["Elnath"], "licenseUrl": props.VRM_LICENSE_URL,
                 "avatarPermission": "everyone", "commercialUsage": "corporation",
                 "creditNotation": "unnecessary", "modification": "allowModificationRedistribution",
                 "allowRedistribution": True, "allowExcessivelyViolentUsage": False,
                 "allowExcessivelySexualUsage": False, "allowPoliticalOrReligiousUsage": False,
                 "allowAntisocialOrHateUsage": False},
        "humanoid": {"humanBones": {name: {"node": i + 1} for i, name in enumerate(names)}}}}
    return document, binary


def pack(document, binary):
    text = json.dumps(document).encode()
    text += b" " * (-len(text) % 4)
    chunks = struct.pack("<II", len(text), props.JSON_CHUNK) + text
    chunks += struct.pack("<II", len(binary), props.BIN_CHUNK) + binary
    return struct.pack("<4sII", b"glTF", 2, 12 + len(chunks)) + chunks


class ValidateProps(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.which = self.enterContext(patch("shutil.which", return_value=None))
        self.run_cli = self.enterContext(patch("subprocess.run"))

    def check(self, data, name="prop.glb", **options):
        path = self.root / name
        path.write_bytes(data if isinstance(data, bytes) else pack(*data))
        return props.check_file(path, **options)

    def main(self, *args):
        self.log = io.StringIO()
        with redirect_stdout(self.log), redirect_stderr(self.log):
            return props.main(list(map(str, args)))

    def assert_error(self, report, text):
        self.assertTrue(any(text in error for error in report["errors"]), (text, report["errors"]))

    def test_valid_prop_and_avatar(self):
        for data, name in ((model(), "prop.glb"), (avatar(), "body.VRM")):
            report = self.check(data, name)
            self.assertEqual((report["errors"], report["warnings"]), ([], []))

    def test_gltf_json_with_external_data_is_a_warning(self):
        document, _ = model()
        document["buffers"][0]["uri"] = "prop.bin"
        report = self.check(json.dumps(document).encode(), "prop.gltf")
        self.assertEqual(report["errors"], [])
        self.assertIn("external", report["warnings"][0])

    def test_broken_containers(self):
        good = pack(*model())
        json_length = struct.unpack_from("<I", good, 12)[0]
        for data, text in (
            (b"", "truncated"), (b"nope" + good[4:], "magic"),
            (good[:4] + struct.pack("<I", 1) + good[8:], "version"),
            (good + b"\0\0\0\0", "header says"), (good[:-4], "header says"),
            (good[:12] + struct.pack("<I", 1 << 30) + good[16:], "past the end"),
            (good[:12] + struct.pack("<I", json_length - 1) + good[16:], "multiple of 4"),
            (good[:16] + b"BIN\0" + good[20:], "not JSON"),
        ):
            with self.subTest(text):
                self.assert_error(self.check(data), text)
        for text, wanted in (("{", "invalid"), ("[]", "not an object"), ('{"a":NaN}', "NaN"),
                             ('{"a":1,"a":2}', "repeats"), ("[" * 200_000, "invalid")):
            self.assert_error(self.check(text.encode(), "bad.gltf"), wanted)

    def test_size_limits_and_unknown_files(self):
        self.assert_error(self.check(model(), max_bytes=64), "exceeds")
        self.assert_error(self.check(b"x", "prop.txt"), "Expected")
        self.assert_error(props.check_file(self.root / "missing.glb"), "missing.glb")

    def test_structural_errors(self):
        def edit(path, value):
            document, binary = avatar()
            *parents, last = path
            at = document
            for key in parents:
                at = at[key]
            if value is None:
                del at[last]
            else:
                at[last] = value
            return document, binary

        meta = ("extensions", "VRMC_vrm", "meta")
        cases = [
            (("asset", "version"), "1.0", "asset.version"),
            (("nodes", 0, "translation"), [0, 1e999, 0], "Infinity"),
            (("nodes", 0, "translation"), [0, 10 ** 400, 0], "finite"),
            (("nodes", 0, "rotation"), [0, 0, 0, 2], "unit quaternion"),
            (("nodes", 0, "scale"), [1, 1], "scale"),
            (("nodes", 0, "mesh"), 9, "outside"),
            (("nodes", 1, "children"), [1], "own ancestor"),
            (("nodes", 0), "node", "not an object"),
            (("scenes", 0, "nodes"), [99], "outside"),
            (("meshes",), [], "no meshes"),
            (("meshes", 0, "primitives"), [], "no primitives"),
            (("meshes", 0, "primitives", 0, "attributes"), {}, "POSITION"),
            (("meshes", 0, "primitives", 0, "attributes", "NORMALS"), 0, "not a glTF attribute"),
            (("meshes", 0, "primitives", 0, "attributes", "TANGENT"), 0, "has type"),
            (("meshes", 0, "primitives", 0, "attributes", "_SOFT_BELLY"), 0, "float scalar"),
            (("meshes", 0, "primitives", 0, "attributes", "_SOFT_ARM"), 0, "Unknown soft"),
            (("meshes", 0, "primitives", 0, "attributes", "WEIGHTS_0"), 0, "without the other"),
            (("meshes", 0, "primitives", 0, "material"), True, "outside"),
            (("accessors", 0, "max"), None, "finite bounds"),
            (("accessors", 0, "max"), [2, 1, 0], "does not match"),
            (("accessors", 0, "min"), [5, 0, 0], "min above max"),
            (("accessors", 0, "count"), 4, "past its buffer view"),
            (("accessors", 0, "byteOffset"), 2, "aligned"),
            (("accessors", 0, "type"), ["VEC3"], "invalid type"),
            (("bufferViews", 0, "byteLength"), 4096, "past its buffer"),
            (("buffers", 0, "uri"), "other.bin", "outside the file"),
            (("buffers", 0, "byteLength"), 8, "BIN chunk"),
            (("materials",), [], "no materials"),
            (("materials", 0, "pbrMetallicRoughness", "baseColorFactor"), [2, 0, 0, 1], "from 0 to 1"),
            (("skins",), [], "no skin"),
            (("skins", 0, "joints"), [], "no joints"),
            (("skins", 0, "joints"), [1, 1], "repeats"),
            (("extensions",), None, "VRMC_vrm is missing"),
            (("extensions", "VRMC_vrm", "specVersion"), "0.0", "specVersion"),
            (("extensions", "VRMC_vrm", "humanoid", "humanBones", "head"), None, "head"),
            (("extensions", "VRMC_vrm", "humanoid", "humanBones", "head", "node"), 1, "share a node"),
            ((*meta, "name"), " ", "meta.name"),
            ((*meta, "authors"), [], "meta.authors"),
            ((*meta, "licenseUrl"), None, "meta.licenseUrl"),
            ((*meta, "licenseUrl"), "https://example.com", "meta.licenseUrl"),
            ((*meta, "modification"), "maybe", "meta.modification"),
            ((*meta, "allowRedistribution"), "yes", "meta.allowRedistribution"),
        ]
        for path, value, text in cases:
            with self.subTest(path=path, value=str(value)[:40]):
                self.assert_error(self.check(edit(path, value), "body.vrm"), text)

    def test_non_finite_vertices(self):
        for bad in (float("nan"), float("inf")):
            self.assert_error(self.check(model((bad, *TRIANGLE[1:]))), "NaN or infinity")

    def test_normals_that_are_not_unit_length_are_a_warning(self):
        for z, warnings in ((0, 1), (1, 0)):
            document, binary = model()
            binary += struct.pack("<9f", *(0, 0, 1) * 2, 0, 0, z)
            document["buffers"][0]["byteLength"] = len(binary)
            document["bufferViews"].append({"buffer": 0, "byteOffset": 36, "byteLength": 36})
            document["accessors"].append({"bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3"})
            document["meshes"][0]["primitives"][0]["attributes"]["NORMAL"] = 1
            report = self.check((document, binary))
            self.assertEqual((report["errors"], len(report["warnings"])), ([], warnings))

    def test_sparse_accessors_check_only_finite_base_data(self):
        def sparse(positions=TRIANGLE):
            """Vertex 1 moves to x=2, and the zero base normals become unit length."""
            document, binary = model(positions)
            parts = (struct.pack("<3f", 2, 0, 0), bytes(36), struct.pack("<9f", *(0, 0, 1) * 3),
                     struct.pack("<4B", 1, 0, 0, 0), struct.pack("<4B", 0, 1, 2, 0))
            for part in parts:
                document["bufferViews"].append({"buffer": 0, "byteOffset": len(binary), "byteLength": len(part)})
                binary += part
            document["buffers"][0]["byteLength"] = len(binary)
            document["accessors"][0] |= {"max": [2, 1, 0], "sparse": {
                "count": 1, "indices": {"bufferView": 4, "componentType": 5121}, "values": {"bufferView": 1}}}
            document["accessors"].append({
                "bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC3", "sparse": {
                    "count": 3, "indices": {"bufferView": 5, "componentType": 5121}, "values": {"bufferView": 3}}})
            document["meshes"][0]["primitives"][0]["attributes"]["NORMAL"] = 1
            return document, binary

        report = self.check(sparse())
        self.assertEqual(report["errors"], [])
        self.assertEqual(len(report["warnings"]), 2)
        self.assertTrue(all("is sparse" in warning for warning in report["warnings"]))
        self.assert_error(self.check(sparse((float("nan"), *TRIANGLE[1:]))), "NaN or infinity")

    def test_interleaved_vertices_are_read_by_stride(self):
        document, _ = model()
        rows = [TRIANGLE[i:i + 3] for i in (0, 3, 6)]
        binary = b"".join(struct.pack("<3ff", *row, float("nan")) for row in rows)
        document["buffers"][0]["byteLength"] = len(binary)
        document["bufferViews"][0] |= {"byteLength": len(binary), "byteStride": 16}
        self.assertEqual(self.check((document, binary))["errors"], [])

    def test_soft_masks_complete_partial_and_required(self):
        document, binary = model()
        binary += bytes(12)
        document["buffers"][0]["byteLength"] = len(binary)
        document["bufferViews"].append({"buffer": 0, "byteOffset": 36, "byteLength": 12})
        document["accessors"].append({"bufferView": 1, "componentType": 5126, "count": 3, "type": "SCALAR"})
        attributes = document["meshes"][0]["primitives"][0]["attributes"]
        attributes |= {name: 1 for name in props.SOFT_MASKS}
        self.assertEqual(self.check((document, binary), require_soft_masks=True)["errors"], [])
        partial = copy.deepcopy(document)
        del partial["meshes"][0]["primitives"][0]["attributes"]["_SOFT_BELLY"]
        report = self.check((partial, binary))
        self.assertIn("_SOFT_BELLY", report["warnings"][0])
        self.assert_error(self.check((partial, binary), require_soft_masks=True), "nine")
        source = (ROOT / "crates/elnath_client/src/secondary/soft_tissue.rs").read_text(encoding="utf-8")
        for index, name in enumerate(props.SOFT_MASKS):
            self.assertIn(f'mask("{name}", {index})', source)

    def test_bundled_avatars_pass_unchanged(self):
        for name, masks in (("yura.vrm", 9), ("traveler-layered.vrm", 0)):
            path = AVATARS / name
            digest = hashlib.sha256(path.read_bytes()).digest()
            report = props.check_file(path)
            self.assertEqual(report["errors"], [], name)
            self.assertEqual(len(report["soft_masks"]), masks)
            self.assertFalse([w for w in report["warnings"] if "unit length" in w], name)
            self.assertEqual(hashlib.sha256(path.read_bytes()).digest(), digest)

    def test_exit_codes_and_report(self):
        good, bad = self.root / "good.glb", self.root / "bad.glb"
        good.write_bytes(pack(*model()))
        bad.write_bytes(b"glTF")
        out = self.root / "report.json"
        self.assertEqual(self.main(good, "--json-out", out), 0)
        self.assertIn("skipped", self.log.getvalue())
        report = json.loads(out.read_text(encoding="utf-8"))
        self.assertEqual((report["khronos_installed"], report["files"][0]["status"]), (False, "pass"))
        self.assertEqual(self.main(good, "--json-out", out), 2)
        self.assertEqual(self.main(good, bad), 1)
        self.assertEqual(self.main(good, "--require-gltf-validator"), 2)
        for args in ([], [good, "--json-out", good], [good, "--max-bytes", 0], [good, "--json", "x"]):
            with self.assertRaises(SystemExit) as refusal:
                self.main(*args)
            self.assertEqual(refusal.exception.code, 2)
        self.run_cli.assert_not_called()

    def test_oversized_integer_fails_only_its_own_file(self):
        bad, good, out = self.root / "bad.gltf", self.root / "good.glb", self.root / "report.json"
        bad.write_text('{"a":' + "9" * 5_000 + "}", encoding="utf-8")
        good.write_bytes(pack(*model()))
        self.assertEqual(self.main(bad, good, "--json-out", out), 1)
        files = json.loads(out.read_text(encoding="utf-8"))["files"]
        self.assertEqual([row["status"] for row in files], ["fail", "pass"])
        self.assert_error(files[0], "JSON is invalid")

    def test_warnings_as_errors(self):
        document, binary = model()
        del document["meshes"][0]["primitives"][0]["material"]
        path = self.root / "plain.glb"
        path.write_bytes(pack(document, binary))
        self.assertEqual(self.main(path), 0)
        self.assertEqual(self.main(path, "--warnings-as-errors"), 1)

    def test_khronos_validator_is_used_when_installed(self):
        self.which.return_value = str(self.root / "bin" / "gltf_validator")
        body, prop = self.root / "body.vrm", self.root / "prop.glb"
        body.write_bytes(pack(*avatar()))
        prop.write_bytes(pack(*model()))
        seen = []

        def answer(code, errors):
            def run(command, **_):
                self.assertEqual(command[1], "--stdout")
                target = Path(command[2])
                seen.append(target)
                self.assertEqual(target.suffix, ".glb")
                self.assertTrue(target.is_file())
                return subprocess.CompletedProcess(command, code, json.dumps(
                    {"issues": {"numErrors": errors, "numWarnings": 1,
                                "messages": [{"code": "BAD_THING", "severity": 0}] * errors}}), "")
            return run

        self.run_cli.side_effect = answer(0, 0)
        self.assertEqual(self.main(body, prop), 0)
        self.assertIn("0 errors, 1 warnings", self.log.getvalue())
        self.assertNotEqual(seen[0], body.resolve())
        self.assertEqual(seen[1], prop.resolve())
        self.run_cli.side_effect = answer(1, 3)
        self.assertEqual(self.main(prop), 1)
        self.assertIn("BAD_THING: 3", self.log.getvalue())
        # A tool that gives no verdict must not look like a pass.
        self.run_cli.side_effect = answer(1, 0)
        self.assertEqual(self.main(prop), 2)
        for failure in (subprocess.TimeoutExpired("x", 1), OSError("denied")):
            self.run_cli.side_effect = failure
            self.assertEqual(self.main(prop), 2)
        self.run_cli.side_effect = None
        self.run_cli.return_value = subprocess.CompletedProcess([], 0, "not json", "")
        self.assertEqual(self.main(prop), 2)

    def test_validator_in_the_current_folder_is_ignored(self):
        self.which.return_value = str(Path.cwd() / "gltf_validator")
        self.assertIsNone(props.find_validator("gltf_validator"))
        self.assertIsNotNone(props.find_validator("./gltf_validator"))


if __name__ == "__main__":
    unittest.main()
