"""Offline tests for validate_props.py with generated models and the bundled avatars."""
from contextlib import redirect_stderr, redirect_stdout
import base64
import copy
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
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
REAL_WHICH = shutil.which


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
    data = attribute((document, binary), "JOINTS_0", 5121, (0, 0, 0, 0))
    return attribute(data, "WEIGHTS_0", props.FLOAT, (1, 0, 0, 0))


def pack(document, binary):
    text = json.dumps(document).encode()
    text += b" " * (-len(text) % 4)
    chunks = struct.pack("<II", len(text), props.JSON_CHUNK) + text
    chunks += struct.pack("<II", len(binary), props.BIN_CHUNK) + binary
    return struct.pack("<4sII", b"glTF", 2, 12 + len(chunks)) + chunks


def attribute(data, name, component, values, normalized=False):
    """Three vertices with invalid padding before each element to exercise stride and offset."""
    document, binary = data
    width = len(values)
    row = struct.pack(f"<{width}" + props.COMPONENTS[component][0], *values)
    stride = len(row) + 4
    document["bufferViews"].append(dict(buffer=0, byteOffset=len(binary), byteLength=3 * stride,
                                        byteStride=stride))
    binary += (b"\xff" * 4 + row) * 3
    document["buffers"][0]["byteLength"] = len(binary)
    document["accessors"].append(dict(bufferView=len(document["bufferViews"]) - 1, byteOffset=4,
                                      count=3, componentType=component, normalized=normalized,
                                      type="SCALAR" if width == 1 else f"VEC{width}"))
    document["meshes"][0]["primitives"][0]["attributes"][name] = len(document["accessors"]) - 1
    return document, binary


def substitute(data, name, indices, values, zero_base=False):
    document, binary = data
    index = document["meshes"][0]["primitives"][0]["attributes"][name]
    row = document["accessors"][index]
    if zero_base:
        row.pop("bufferView")
        row.pop("byteOffset")
    first = len(document["bufferViews"])
    for payload in (bytes(indices), struct.pack(f"<{len(values)}f", *values)):
        document["bufferViews"].append(dict(buffer=0, byteOffset=len(binary), byteLength=len(payload)))
        binary += payload + bytes(-len(payload) % 4)
    document["buffers"][0]["byteLength"] = len(binary)
    row["sparse"] = dict(count=len(indices), indices=dict(bufferView=first, componentType=5121),
                         values=dict(bufferView=first + 1))
    return document, binary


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

    def test_skinned_external_buffers_skip_value_checks(self):
        doc, binary = avatar()
        for uri in ("body.bin", "data:application/octet-stream;base64," + base64.b64encode(binary).decode()):
            doc["buffers"][0]["uri"] = uri
            report = self.check(json.dumps(doc).encode(), "body.gltf")
            self.assertEqual(report["errors"], [])
            self.assertEqual(report["warnings"], ["buffers[0] data is external and was not read"])

    def test_skin_binding_requires_set_zero_on_every_primitive(self):
        doc, binary = avatar()
        doc["meshes"][0]["primitives"].append(dict(attributes=dict(POSITION=0), material=0))
        self.assert_error(self.check((doc, binary)), "requires JOINTS_0 and WEIGHTS_0")

    def test_invalid_weights_format_is_not_an_unpaired_set(self):
        doc, binary = avatar()
        doc["accessors"][-1]["normalized"] = True
        report = self.check((doc, binary))
        self.assert_error(report, "normalized unsigned")
        self.assertEqual(len(report["errors"]), 1)

    def test_sparse_weights_with_and_without_strided_base(self):
        for zero in (False, True):
            indices = [0, 1, 2] if zero else [1]
            for value in (1, .75):
                data = substitute(avatar(), "WEIGHTS_0", indices, [value, 0, 0, 0] * len(indices), zero)
                report = self.check(data)
                if value == 1:
                    self.assertEqual(report["errors"], [])
                else:
                    self.assert_error(report, "skin weights sum")

    def test_implicit_zero_joints_masks_and_weights(self):
        doc, binary = attribute(avatar(), "_SOFT_BELLY", props.FLOAT, (.5,))
        for index in (1, 3, 2):
            row = doc["accessors"][index]
            row.pop("bufferView")
            row.pop("byteOffset")
            report = self.check((doc, binary))
            if index == 2:
                self.assert_error(report, "skin weights sum")
            else:
                self.assertEqual(report["errors"], [])

    def test_offset_without_a_view_must_be_the_number_zero(self):
        for offset, valid in [(0, True), (False, False), (None, False), (0.5, False), (4, False)]:
            with self.subTest(offset=offset):
                doc, binary = attribute(avatar(), "_SOFT_BELLY", props.FLOAT, (.5,))
                doc["accessors"][3].pop("bufferView")
                doc["accessors"][3]["byteOffset"] = offset
                report = self.check((doc, binary))
                if valid:
                    self.assertEqual(report["errors"], [])
                else:
                    self.assert_error(report, "offset without a buffer view")

    def test_sparse_masks_validate_replacements_and_indices(self):
        for indices, values, error in [
            ([1], [.5], None), ([1], [1.1], "_SOFT_BELLY"), ([3], [.1], "sparse"),
            ([1, 1], [.2, .3], "sparse"), ([2, 0], [.2, .3], "sparse"), ([0, 2], [.1], "sparse"),
        ]:
            with self.subTest(indices=indices, values=values):
                data = attribute(model(), "_SOFT_BELLY", props.FLOAT, (0,))
                report = self.check(substitute(data, "_SOFT_BELLY", indices, values, True))
                if error:
                    self.assert_error(report, error)
                else:
                    self.assertEqual(report["errors"], [])

    def test_sparse_expansion_is_bounded(self):
        doc, binary = model()
        doc["accessors"].append(dict(type="SCALAR", componentType=props.FLOAT, count=2 ** 40))
        self.assert_error(self.check((doc, binary)), "expanded accessor byte limit")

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
            (("meshes", 0, "primitives", 0, "attributes", "WEIGHTS_0"), None, "without the other"),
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

    def test_soft_mask_data_and_shape(self):
        for bad in (float("nan"), float("inf"), -0.001, 1.001):
            with self.subTest(value=bad):
                report = self.check(attribute(model(), "_SOFT_BELLY", props.FLOAT, (bad,)))
                self.assert_error(report, "_SOFT_BELLY")
        for change, text in [
            (dict(componentType=5123), "float scalar"), (dict(type="VEC2"), "float scalar"),
            (dict(count=2), "different lengths"), (dict(normalized=True), "float scalar"),
            (dict(sparse={}), "sparse"),
        ]:
            with self.subTest(change=change):
                data = attribute(model(), "_SOFT_BELLY", props.FLOAT, (.5,))
                data[0]["accessors"][-1].update(change)
                self.assert_error(self.check(data), text)
        for value in (0, 1):
            self.assertEqual(self.check(attribute(model(), "_SOFT_BELLY", props.FLOAT, (value,)))["errors"], [])

    def test_joint_bounds_follow_each_skin_bound_to_the_mesh(self):
        for component in (5121, 5123):
            with self.subTest(component=component):
                data = attribute(avatar(), "WEIGHTS_0", props.FLOAT, (1, 0, 0, 0))
                data = attribute(data, "JOINTS_0", component, (0, 0, 0, 1))
                doc, _ = data
                doc["skins"].append({"joints": [1]})
                self.assertEqual(self.check(data)["errors"], [])  # unused short skin
                doc["nodes"].append({"mesh": 0, "skin": 1})
                self.assert_error(self.check(data), "JOINTS_0 joint index outside")

    def test_weight_values_and_normalization(self):
        for weights, text in [
            ((float("nan"), 0, 0, 0), "non-finite"), ((float("inf"), 0, 0, 0), "non-finite"),
            ((.75, .5, -.25, 0), "negative"), ((0, 0, 0, 0), "sum"),
            ((.5, .49, 0, 0), "sum"), ((.5, .51, 0, 0), "sum"),
        ]:
            with self.subTest(weights=weights):
                data = attribute(avatar(), "JOINTS_0", 5121, (0, 1, 2, 3))
                data = attribute(data, "WEIGHTS_0", props.FLOAT, weights)
                self.assert_error(self.check(data), text)
        data = attribute(avatar(), "JOINTS_0", 5121, (0, 1, 2, 3))
        data = attribute(data, "WEIGHTS_0", props.FLOAT, (.5, .500001, 0, 0))
        self.assertEqual(self.check(data)["errors"], [])

    def test_weight_sum_across_sets_and_normalized_integer_storage(self):
        for component, maximum in ((5121, 255), (5123, 65535)):
            with self.subTest(component=component):
                data = attribute(avatar(), "JOINTS_0", 5121, (0, 1, 2, 3))
                data = attribute(data, "JOINTS_1", 5121, (4, 5, 6, 7))
                data = attribute(data, "WEIGHTS_0", component, (maximum - 64, 0, 0, 0), True)
                data = attribute(data, "WEIGHTS_1", component, (64, 0, 0, 0), True)
                self.assertEqual(self.check(data)["errors"], [])
                data[0]["accessors"][-1]["normalized"] = False
                self.assert_error(self.check(data), "normalized unsigned")
                # One storage step is far inside the tolerance for floats.
                for step in (63, 65):
                    data = attribute(data, "WEIGHTS_1", component, (step, 0, 0, 0), True)
                    self.assert_error(self.check(data), "sum")
        # A byte set and a short set share one exact total. A float set brings rounding.
        for component, value, normalized, bad in [
            (5123, 64 * 257, True, 64 * 257 - 1), (props.FLOAT, 64 / 255 + 1e-6, False, .25),
        ]:
            with self.subTest(component=component):
                data = attribute(avatar(), "JOINTS_0", 5121, (0, 1, 2, 3))
                data = attribute(data, "JOINTS_1", 5121, (4, 5, 6, 7))
                data = attribute(data, "WEIGHTS_0", 5121, (255 - 64, 0, 0, 0), True)
                data = attribute(data, "WEIGHTS_1", component, (value, 0, 0, 0), normalized)
                self.assertEqual(self.check(data)["errors"], [])
                data = attribute(data, "WEIGHTS_1", component, (bad, 0, 0, 0), normalized)
                self.assert_error(self.check(data), "sum")

    def test_vrm_declarations_checked_regardless_of_filename(self):
        for edit, text in [
            (lambda d: d.pop("extensions"), "VRMC_vrm is missing"),
            (lambda d: d.pop("extensionsUsed"), "extensionsUsed"),
            (lambda d: d.update(extensionsUsed="VRMC_vrm"), "extensionsUsed"),
            (lambda d: d.update(extensionsUsed=["VRMC_vrm", "VRMC_vrm"]), "extensionsUsed"),
            (lambda d: d.update(extensions={"VRMC_vrm": None}), "VRMC_vrm is missing"),
            (lambda d: d["extensions"]["VRMC_vrm"].pop("specVersion"), "specVersion"),
            (lambda d: d["extensions"]["VRMC_vrm"].pop("meta"), "meta.name"),
            (lambda d: d["extensions"]["VRMC_vrm"].update(humanoid=[]), "humanoid"),
            (lambda d: d["extensions"]["VRMC_vrm"].update(expressions=1), "expressions"),
            (lambda d: d["extensions"]["VRMC_vrm"]["humanoid"].pop("humanBones"), "hips"),
        ]:
            with self.subTest(text=text):
                doc, binary = avatar()
                edit(doc)
                self.assert_error(self.check((doc, binary)), text)
        doc, binary = model()
        doc["extensionsRequired"] = ["VRMC_vrm"]
        self.assert_error(self.check((doc, binary)), "VRMC_vrm is missing")
        doc["buffers"][0]["uri"] = "prop.bin"
        self.assert_error(self.check(json.dumps(doc).encode(), "body.gltf"), "VRMC_vrm is missing")
        self.assertEqual(self.check(avatar(), "body.glb")["errors"], [])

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

    def test_vrm_optional_sections_and_morph_references(self):
        doc, binary = avatar()
        doc["meshes"][0]["primitives"][0]["targets"] = [dict(POSITION=0)]
        vrm = doc["extensions"]["VRMC_vrm"]
        bind = dict(node=0, index=0, weight=1)
        vrm["expressions"] = dict(preset=dict(blink=dict(morphTargetBinds=[bind])))
        vrm["firstPerson"] = dict(meshAnnotations=[dict(node=0, type="auto")])
        self.assertEqual(self.check((doc, binary))["errors"], [])
        for field, value, error in (
            ("expressions", dict(preset=[]), "preset"),
            ("expressions", dict(custom=dict(wink=False)), "wink"),
            ("expressions", dict(preset=dict(blink=dict(morphTargetBinds={}))), "morphTargetBinds"),
            ("expressions", dict(custom=dict(wink=dict(isBinary=1))), "isBinary"),
            ("expressions", dict(custom=dict(wink=dict(materialColorBinds=[dict(material=9)]))), "material"),
            ("expressions", dict(custom=dict(wink=dict(textureTransformBinds=[dict(material=0, scale=1)]))),
             "scale"),
            ("firstPerson", dict(meshAnnotations=[dict(node=999, type="auto")]), "node"),
            ("lookAt", dict(offsetFromHeadBone=[0]), "offsetFromHeadBone"),
            ("lookAt", dict(rangeMapVerticalUp=[]), "rangeMapVerticalUp"),
        ):
            with self.subTest(field=field, value=value):
                modified = copy.deepcopy(doc)
                modified["extensions"]["VRMC_vrm"][field] = value
                self.assert_error(self.check((modified, binary)), error)
        for key, value in (("node", 999), ("node", 1), ("index", 1), ("index", False), ("weight", 2)):
            with self.subTest(key=key, value=value):
                old, bind[key] = bind[key], value
                self.assert_error(self.check((doc, binary)), key)
                bind[key] = old

    def test_sparse_accessors_validate_effective_bounds_and_normals(self):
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
        self.assertEqual(report["warnings"], [])
        self.assert_error(self.check(sparse((float("nan"), *TRIANGLE[1:]))), "NaN or infinity")
        self.assert_error(self.check(sparse((*TRIANGLE[:3], float("inf"), *TRIANGLE[4:]))), "NaN or infinity")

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

    def test_find_validator_strips_cwd_from_path_and_blocks_shadowing(self):
        fake_cwd = (self.root / "cwd").resolve()
        fake_bin = (self.root / "bin").resolve()
        fake_cwd.mkdir()
        fake_bin.mkdir()
        # Verify path= passed to shutil.which strips CWD, "." and empty segments.
        raw_path = os.pathsep.join(["", ".", str(fake_cwd), str(fake_bin)])
        self.which.reset_mock()
        self.which.return_value = str(fake_bin / "gltf_validator.exe")
        with patch.object(Path, "cwd", return_value=fake_cwd), patch.dict(os.environ, {"PATH": raw_path}):
            found = props.find_validator("gltf_validator")
        self.assertEqual(found, (fake_bin / "gltf_validator.exe").absolute())
        self.which.assert_called_once_with("gltf_validator", path=str(fake_bin))

        # With real shutil.which: a CWD-shadowed executable cannot hijack a bare name,
        # and a legitimate executable later on PATH is still resolved.
        exe_name = "fake_gltf_val.cmd" if sys.platform == "win32" else "fake_gltf_val"
        cwd_exe = fake_cwd / exe_name
        bin_exe = fake_bin / exe_name
        cwd_exe.write_text("@echo bad\r\n" if sys.platform == "win32" else "#!/bin/sh\n", encoding="utf-8")
        if sys.platform != "win32":
            cwd_exe.chmod(0o755)
        old_cwd = Path.cwd()
        os.chdir(fake_cwd)
        try:
            with patch("shutil.which", new=REAL_WHICH), patch.dict(os.environ, {"PATH": raw_path}):
                self.assertIsNone(props.find_validator("fake_gltf_val"))
            bin_exe.write_text("@echo good\r\n" if sys.platform == "win32" else "#!/bin/sh\n", encoding="utf-8")
            if sys.platform != "win32":
                bin_exe.chmod(0o755)
            with patch("shutil.which", new=REAL_WHICH), patch.dict(os.environ, {"PATH": raw_path}):
                resolved = props.find_validator("fake_gltf_val")
            self.assertIsNotNone(resolved)
            self.assertEqual(resolved.resolve(), bin_exe.resolve())
        finally:
            os.chdir(old_cwd)

    def test_oob_indices_integer_position_normal_tangent_and_int_bounds(self):
        # Out-of-bounds primitive indices (>= vertex_count = 3).
        for idx_ct, fmt, bad_idx in ((5121, "<3B", 3), (5123, "<3H", 5), (5125, "<3I", 99)):
            with self.subTest(oob_idx_ct=idx_ct):
                doc, binary = model()
                idx_bytes = struct.pack(fmt, 0, 1, bad_idx)
                offset = len(binary)
                binary += idx_bytes + bytes(-len(idx_bytes) % 4)
                doc["bufferViews"].append({"buffer": 0, "byteOffset": offset, "byteLength": len(idx_bytes)})
                doc["accessors"].append({
                    "bufferView": len(doc["bufferViews"]) - 1,
                    "componentType": idx_ct, "count": 3, "type": "SCALAR",
                })
                doc["meshes"][0]["primitives"][0]["indices"] = len(doc["accessors"]) - 1
                doc["buffers"][0]["byteLength"] = len(binary)
                self.assert_error(self.check((doc, binary)), f"references vertex {bad_idx}")

        # POSITION, NORMAL, and TANGENT must use FLOAT (5126) without normalization.
        for attr_name, kind, width, ct, fmt in (
            ("POSITION", "VEC3", 3, 5123, "<9H"),
            ("NORMAL", "VEC3", 3, 5122, "<9h"),
            ("TANGENT", "VEC4", 4, 5121, "<12B"),
        ):
            with self.subTest(non_float_attr=attr_name):
                doc, binary = model()
                raw = struct.pack(fmt, *([0, 0, 1, 1][:width] * 3))
                offset = len(binary)
                binary += raw + bytes(-len(raw) % 4)
                doc["bufferViews"].append({"buffer": 0, "byteOffset": offset, "byteLength": len(raw)})
                acc = {
                    "bufferView": len(doc["bufferViews"]) - 1,
                    "componentType": ct, "count": 3, "type": kind,
                }
                if attr_name == "POSITION":
                    acc["min"] = [0, 0, 0]
                    acc["max"] = [0, 0, 1]
                doc["accessors"].append(acc)
                doc["meshes"][0]["primitives"][0]["attributes"][attr_name] = len(doc["accessors"]) - 1
                doc["buffers"][0]["byteLength"] = len(binary)
                self.assert_error(self.check((doc, binary)), f"{attr_name} expected FLOAT (5126)")

        # Integer accessor min/max bounds validation (valid passes, mismatched fails).
        for bound_max, should_pass in (([2], True), ([1], False), ([5], False)):
            with self.subTest(int_bound_max=bound_max):
                doc, binary = model()
                idx_bytes = struct.pack("<3H", 0, 1, 2)
                offset = len(binary)
                binary += idx_bytes + bytes(-len(idx_bytes) % 4)
                doc["bufferViews"].append({"buffer": 0, "byteOffset": offset, "byteLength": len(idx_bytes)})
                doc["accessors"].append({
                    "bufferView": len(doc["bufferViews"]) - 1,
                    "componentType": 5123, "count": 3, "type": "SCALAR",
                    "min": [0], "max": bound_max,
                })
                doc["meshes"][0]["primitives"][0]["indices"] = len(doc["accessors"]) - 1
                doc["buffers"][0]["byteLength"] = len(binary)
                report = self.check((doc, binary))
                if should_pass:
                    self.assertEqual(report["errors"], [])
                else:
                    self.assert_error(report, "accessors[1].max does not match its data")

    def test_padded_integer_matrix_accessor_extrema_streaming(self):
        # MAT2 BYTE (5120): 2-byte columns padded to 4-byte col_stride, with interleaved
        # byteStride=12 (> element=8) and extreme garbage in padding bytes to prove padding is ignored.
        mat2_items = [
            (10, -5, 20, 3),
            (-12, 8, -3, 15),
            (4, 2, 7, -9),
        ]
        mat2_min = [-12, -5, -3, -9]
        mat2_max = [10, 8, 20, 15]
        mat2_raw = bytearray()
        for c0r0, c0r1, c1r0, c1r1 in mat2_items:
            mat2_raw += struct.pack("<2b2b", c0r0, c0r1, 127, -128)
            mat2_raw += struct.pack("<2b2b", c1r0, c1r1, -128, 127)
            mat2_raw += struct.pack("<4b", 127, -128, 127, -128)  # extra row stride padding

        for low, high, expected_err in (
            (mat2_min, mat2_max, None),
            ([-11, -5, -3, -9], mat2_max, "accessors[1].min does not match its data"),
            (mat2_min, [10, 8, 20, 14], "accessors[1].max does not match its data"),
        ):
            with self.subTest(mat2=(low, high)):
                doc, binary = model()
                offset = len(binary)
                binary += bytes(mat2_raw)
                doc["bufferViews"].append({
                    "buffer": 0, "byteOffset": offset, "byteLength": len(mat2_raw), "byteStride": 12,
                })
                doc["accessors"].append({
                    "bufferView": len(doc["bufferViews"]) - 1,
                    "componentType": 5120, "count": len(mat2_items), "type": "MAT2",
                    "min": low, "max": high,
                })
                doc["buffers"][0]["byteLength"] = len(binary)
                report = self.check((doc, binary))
                if expected_err is None:
                    self.assertEqual(report["errors"], [])
                else:
                    self.assert_error(report, expected_err)

        # MAT3 SHORT (5122): 6-byte columns padded to 8-byte col_stride (element=24).
        mat3_items = [
            (1, -200, 3, -4, 500, 6, 7, -8, 9),
            (-100, 2, -300, 40, -5, 600, -70, 80, -900),
        ]
        mat3_min = [-100, -200, -300, -4, -5, 6, -70, -8, -900]
        mat3_max = [1, 2, 3, 40, 500, 600, 7, 80, 9]
        mat3_raw = bytearray()
        for vals in mat3_items:
            for col in range(3):
                c = vals[col * 3:(col + 1) * 3]
                mat3_raw += struct.pack("<3hh", *c, -32768 if col % 2 else 32767)

        for low, high, expected_err in (
            (mat3_min, mat3_max, None),
            (mat3_min, [*mat3_max[:-1], 8], "accessors[1].max does not match its data"),
            ([*mat3_min[:-1], -899], mat3_max, "accessors[1].min does not match its data"),
        ):
            with self.subTest(mat3=(low, high)):
                doc, binary = model()
                offset = len(binary)
                binary += bytes(mat3_raw)
                doc["bufferViews"].append({
                    "buffer": 0, "byteOffset": offset, "byteLength": len(mat3_raw),
                })
                doc["accessors"].append({
                    "bufferView": len(doc["bufferViews"]) - 1,
                    "componentType": 5122, "count": len(mat3_items), "type": "MAT3",
                    "min": low, "max": high,
                })
                doc["buffers"][0]["byteLength"] = len(binary)
                report = self.check((doc, binary))
                if expected_err is None:
                    self.assertEqual(report["errors"], [])
                else:
                    self.assert_error(report, expected_err)

    def test_attribute_name_families_indices_and_joints_component_types(self):
        # Reject unindexed indexed-family names and indexed singleton names.
        for bad_name in ("TEXCOORD", "COLOR", "JOINTS", "WEIGHTS", "POSITION_0",
                         "POSITION_foo", "NORMAL_0", "TANGENT_1", "TEXCOORD_foo",
                         "TEXCOORD_", "TEXCOORD_0_1", "TEXCOORD_\u00b2"):
            with self.subTest(bad_name=bad_name):
                document, binary = model()
                document["meshes"][0]["primitives"][0]["attributes"][bad_name] = 0
                self.assert_error(self.check((document, binary)), "not a glTF attribute")

        # Valid indexed attributes and JOINTS_0 with UNSIGNED_BYTE (5121) and UNSIGNED_SHORT (5123).
        for joints_ct, joints_bytes in ((5121, bytes(12)), (5123, bytes(24))):
            with self.subTest(joints_ct=joints_ct):
                document, binary = model()
                uv_bytes = struct.pack("<6f", 0, 0, 1, 0, 0, 1)
                weights_bytes = struct.pack("<12f", *(1, 0, 0, 0) * 3)
                for chunk, ct, kind, attr in (
                    (uv_bytes, 5126, "VEC2", "TEXCOORD_0"),
                    (joints_bytes, joints_ct, "VEC4", "JOINTS_0"),
                    (weights_bytes, 5126, "VEC4", "WEIGHTS_0"),
                ):
                    offset = len(binary)
                    binary += chunk + bytes(-len(chunk) % 4)
                    document["bufferViews"].append(
                        {"buffer": 0, "byteOffset": offset, "byteLength": len(chunk)})
                    document["accessors"].append({
                        "bufferView": len(document["bufferViews"]) - 1,
                        "componentType": ct, "count": 3, "type": kind,
                    })
                    document["meshes"][0]["primitives"][0]["attributes"][attr] = len(document["accessors"]) - 1
                document["buffers"][0]["byteLength"] = len(binary)
                self.assertEqual(self.check((document, binary))["errors"], [])

        # Reject invalid JOINTS_0 component types (FLOAT, UNSIGNED_INT, BYTE).
        for bad_ct, chunk in ((5126, bytes(48)), (5125, bytes(48)), (5120, bytes(12))):
            with self.subTest(bad_joints_ct=bad_ct):
                document, binary = model()
                weights_bytes = struct.pack("<12f", *(1, 0, 0, 0) * 3)
                for data, ct, attr in ((chunk, bad_ct, "JOINTS_0"), (weights_bytes, 5126, "WEIGHTS_0")):
                    offset = len(binary)
                    binary += data
                    document["bufferViews"].append(
                        {"buffer": 0, "byteOffset": offset, "byteLength": len(data)})
                    document["accessors"].append({
                        "bufferView": len(document["bufferViews"]) - 1,
                        "componentType": ct, "count": 3, "type": "VEC4",
                    })
                    document["meshes"][0]["primitives"][0]["attributes"][attr] = len(document["accessors"]) - 1
                document["buffers"][0]["byteLength"] = len(binary)
                self.assert_error(self.check((document, binary)), "expected 5121 or 5123")

        # Valid indices: SCALAR with 5121, 5123, 5125.
        for idx_ct, fmt in ((5121, "<3B"), (5123, "<3H"), (5125, "<3I")):
            with self.subTest(valid_idx_ct=idx_ct):
                document, binary = model()
                idx_bytes = struct.pack(fmt, 0, 1, 2)
                offset = len(binary)
                binary += idx_bytes + bytes(-len(idx_bytes) % 4)
                document["bufferViews"].append(
                    {"buffer": 0, "byteOffset": offset, "byteLength": len(idx_bytes)})
                document["accessors"].append({
                    "bufferView": len(document["bufferViews"]) - 1,
                    "componentType": idx_ct, "count": 3, "type": "SCALAR",
                })
                document["meshes"][0]["primitives"][0]["indices"] = len(document["accessors"]) - 1
                document["buffers"][0]["byteLength"] = len(binary)
                self.assertEqual(self.check((document, binary))["errors"], [])

        # Reject invalid indices: non-SCALAR type or unsupported componentType.
        for bad_type, bad_ct, idx_bytes in (
            ("VEC3", 5123, bytes(18)),
            ("SCALAR", 5126, struct.pack("<3f", 0, 1, 2)),
            ("SCALAR", 5120, struct.pack("<3b", 0, 1, 2)),
            ("SCALAR", 5122, struct.pack("<3h", 0, 1, 2)),
        ):
            with self.subTest(bad_idx=(bad_type, bad_ct)):
                document, binary = model()
                offset = len(binary)
                binary += idx_bytes + bytes(-len(idx_bytes) % 4)
                document["bufferViews"].append(
                    {"buffer": 0, "byteOffset": offset, "byteLength": len(idx_bytes)})
                document["accessors"].append({
                    "bufferView": len(document["bufferViews"]) - 1,
                    "componentType": bad_ct, "count": 3, "type": bad_type,
                })
                document["meshes"][0]["primitives"][0]["indices"] = len(document["accessors"]) - 1
                document["buffers"][0]["byteLength"] = len(binary)
                self.assert_error(self.check((document, binary)), "expected SCALAR with 5121, 5123 or 5125")

    def _indexed_avatar(self, triangles):
        """Build a compact valid VRM 1.0 avatar with `triangles` indexed triangles."""
        document, binary = avatar()
        idx_count = triangles * 3
        idx_bytes = struct.pack("<3H", 0, 1, 2) * triangles
        offset = len(binary)
        binary += idx_bytes + bytes(-len(idx_bytes) % 4)
        document["bufferViews"].append(
            {"buffer": 0, "byteOffset": offset, "byteLength": len(idx_bytes)}
        )
        document["accessors"].append({
            "bufferView": len(document["bufferViews"]) - 1,
            "componentType": 5123,
            "count": idx_count,
            "type": "SCALAR",
        })
        document["meshes"][0]["primitives"][0]["indices"] = len(document["accessors"]) - 1
        document["buffers"][0]["byteLength"] = len(binary)
        return document, binary

    def test_evaluate_avatar_budget_tiers_and_boundaries(self):
        for tier, spec in props.AVATAR_TRIANGLE_BUDGETS.items():
            warn, fail = spec["warn"], spec["fail"]
            self.assertLess(warn, fail, tier)
            self.assertEqual(props.evaluate_avatar_budget(0, tier)["status"], "pass")
            self.assertEqual(props.evaluate_avatar_budget(warn, tier)["status"], "pass")
            warned = props.evaluate_avatar_budget(warn + 1, tier)
            self.assertEqual((warned["status"], warned["over_warn"], warned["over_fail"]), ("warn", 1, 0))
            self.assertEqual(props.evaluate_avatar_budget(fail, tier)["status"], "warn")
            failed = props.evaluate_avatar_budget(fail + 1, tier)
            self.assertEqual((failed["status"], failed["over_fail"]), ("fail", 1))
        na = props.evaluate_avatar_budget(999_999, "lod2_far", is_avatar=False)
        self.assertEqual((na["applicable"], na["status"]), (False, "not_applicable"))
        with self.assertRaises(ValueError):
            props.evaluate_avatar_budget(100, "unknown_tier")
        with self.assertRaises(ValueError):
            props.evaluate_avatar_budget(-1, "hero_lod0")

    def test_avatar_budget_pass_warn_fail_and_report_outputs(self):
        # Use lod2_far (warn=16,000, fail=25,000) for fast synthetic pass/warn/fail VRMs.
        pass_vrm = self.root / "pass.vrm"
        warn_vrm = self.root / "warn.vrm"
        fail_vrm = self.root / "fail.vrm"
        prop_glb = self.root / "prop.glb"

        pass_vrm.write_bytes(pack(*self._indexed_avatar(16_000)))
        warn_vrm.write_bytes(pack(*self._indexed_avatar(20_000)))
        fail_vrm.write_bytes(pack(*self._indexed_avatar(25_001)))
        prop_doc, prop_bin = model()
        idx_bytes = struct.pack("<3H", 0, 1, 2) * 26_000
        prop_doc["bufferViews"].append({"buffer": 0, "byteOffset": len(prop_bin), "byteLength": len(idx_bytes)})
        prop_bin += idx_bytes
        prop_doc["accessors"].append({"bufferView": 1, "componentType": 5123, "count": 78_000, "type": "SCALAR"})
        prop_doc["meshes"][0]["primitives"][0]["indices"] = 1
        prop_doc["buffers"][0]["byteLength"] = len(prop_bin)
        prop_glb.write_bytes(pack(prop_doc, prop_bin))

        # Backward compatibility: default mode without --enforce-avatar-budget exits 0 even on fail_vrm.
        self.assertEqual(self.main(fail_vrm), 0)
        self.assertEqual(self.main(fail_vrm, "--budget-report", "--avatar-tier", "lod2_far"), 0)
        self.assertIn("avatar_budget[lod2_far]: FAIL 25,001 tris", self.log.getvalue())

        # Enforced mode: pass -> 0, warn -> 0 (1 with --warnings-as-errors), fail -> 1, non-VRM prop -> 0.
        out_json = self.root / "budget.json"
        self.assertEqual(
            self.main(pass_vrm, warn_vrm, prop_glb, "--budget-report", "--enforce-avatar-budget",
                      "--avatar-tier", "lod2_far", "--json-out", out_json),
            0,
        )
        text = self.log.getvalue()
        self.assertIn("avatar_budget[lod2_far]: PASS 16,000 tris", text)
        self.assertIn("avatar_budget[lod2_far]: WARN 20,000 tris", text)
        self.assertIn("avatar_budget[lod2_far]: N/A (not a VRM avatar)", text)
        payload = json.loads(out_json.read_text(encoding="utf-8"))
        self.assertEqual(payload["avatar_budget_tier"], "lod2_far")
        self.assertIn("hero_lod0", payload["avatar_budget_policy"])
        self.assertEqual([f["avatar_budget"]["status"] for f in payload["files"]],
                         ["pass", "warn", "not_applicable"])
        self.assertEqual([f["status"] for f in payload["files"]], ["pass", "warn", "pass"])

        self.assertEqual(
            self.main(warn_vrm, "--enforce-avatar-budget", "--avatar-tier", "lod2_far", "--warnings-as-errors"),
            1,
        )
        self.assertEqual(
            self.main(fail_vrm, "--enforce-avatar-budget", "--avatar-tier", "lod2_far"),
            1,
        )
        self.assertIn("Avatar triangle budget (lod2_far)", self.log.getvalue())

    def test_help_says_what_the_lod_tiers_measure(self):
        out = io.StringIO()
        with redirect_stdout(out), self.assertRaises(SystemExit) as stop:
            props.main(["--help"])
        self.assertEqual(stop.exception.code, 0)
        text = " ".join(out.getvalue().split())
        self.assertIn("lod1_mid and lod2_far compare against the inspected file's full triangle count", text)
        self.assertIn("runtime LODs are generated in-engine", text)

    def test_bundled_avatars_budget_behavior(self):
        traveler = AVATARS / "traveler-layered.vrm"
        yura = AVATARS / "yura.vrm"
        # Traveler (75,776 tris) passes both standard_lod0 and hero_lod0.
        self.assertEqual(self.main(traveler, "--enforce-avatar-budget", "--avatar-tier", "standard_lod0"), 0)
        self.assertEqual(self.main(traveler, "--enforce-avatar-budget", "--avatar-tier", "hero_lod0"), 0)
        # Legacy dense Yura (867,696 tris) stays exit 0 unless --enforce-avatar-budget is passed.
        self.assertEqual(self.main(yura, "--budget-report"), 0)
        self.assertIn("avatar_budget[hero_lod0]: FAIL 867,696 tris", self.log.getvalue())
        self.assertEqual(self.main(yura, "--enforce-avatar-budget", "--avatar-tier", "hero_lod0"), 1)

    def test_vrm_spring_bone_validation(self):
        def make_spring_avatar():
            doc, binary = avatar()
            doc["extensionsUsed"].append("VRMC_springBone")
            doc["extensions"]["VRMC_springBone"] = {
                "specVersion": "1.0",
                "colliders": [
                    {"node": 1, "shape": {"sphere": {"offset": [0, 0, 0], "radius": 0.08}}},
                    {"node": 2, "shape": {"capsule": {"offset": [0, 0, 0], "tail": [0, 0.1, 0], "radius": 0.05}}},
                ],
                "colliderGroups": [{"name": "body", "colliders": [0, 1]}],
                "springs": [{
                    "name": "hair",
                    "center": 1,
                    "colliderGroups": [0],
                    "joints": [{
                        "node": 3,
                        "hitRadius": 0.02,
                        "stiffness": 1.5,
                        "gravityPower": 0.5,
                        "gravityDir": [0, -1, 0],
                        "dragForce": 0.4,
                    }],
                }],
            }
            return doc, binary

        self.assertEqual(self.check(make_spring_avatar(), "body.vrm")["errors"], [])

        cases = [
            (lambda d: d["extensions"]["VRMC_springBone"].update(specVersion="0.9"), "specVersion"),
            (lambda d: d["extensionsUsed"].remove("VRMC_springBone"), "extensionsUsed does not list VRMC_springBone"),
            (lambda d: d["extensions"]["VRMC_springBone"]["colliders"][0].update(node=999), "colliders[0].node"),
            (lambda d: d["extensions"]["VRMC_springBone"]["colliders"][0]["shape"]["sphere"].update(radius=-0.1), "radius"),
            (lambda d: d["extensions"]["VRMC_springBone"]["colliders"][1]["shape"]["capsule"].update(radius=-1.0), "radius"),
            (lambda d: d["extensions"]["VRMC_springBone"]["colliders"][1]["shape"]["capsule"].update(tail=[0, 1]), "tail"),
            (lambda d: d["extensions"]["VRMC_springBone"]["colliders"][0].update(shape={}), "sphere or capsule"),
            (lambda d: d["extensions"]["VRMC_springBone"]["colliderGroups"][0].update(colliders=[9]), "colliderGroups[0].colliders"),
            (lambda d: d["extensions"]["VRMC_springBone"]["springs"][0].update(center=999), "springs[0].center"),
            (lambda d: d["extensions"]["VRMC_springBone"]["springs"][0].update(colliderGroups=[5]), "springs[0].colliderGroups"),
            (lambda d: d["extensions"]["VRMC_springBone"]["springs"][0].update(joints=[]), "non-empty array"),
            (lambda d: d["extensions"]["VRMC_springBone"]["springs"][0]["joints"][0].update(node=999), "joints[0].node"),
            (lambda d: d["extensions"]["VRMC_springBone"]["springs"][0]["joints"][0].update(hitRadius=-5.0), "hitRadius"),
            (lambda d: d["extensions"]["VRMC_springBone"]["springs"][0]["joints"][0].update(gravityPower=-9.0), "gravityPower"),
            (lambda d: d["extensions"]["VRMC_springBone"]["springs"][0]["joints"][0].update(stiffness=-0.1), "stiffness"),
            (lambda d: d["extensions"]["VRMC_springBone"]["springs"][0]["joints"][0].update(dragForce=1.5), "dragForce"),
            (lambda d: d["extensions"]["VRMC_springBone"]["springs"][0]["joints"][0].update(gravityDir=[0, -1]), "gravityDir"),
        ]
        for mutate, expected in cases:
            with self.subTest(expected=expected):
                doc, binary = make_spring_avatar()
                mutate(doc)
                self.assert_error(self.check((doc, binary), "body.vrm"), expected)

    def test_primitive_mode_triangles_divisibility_and_normalized_rules(self):
        # Invalid primitive modes.
        for bad_mode in (-1, 7, 99, True, "4"):
            with self.subTest(bad_mode=bad_mode):
                doc, binary = model()
                doc["meshes"][0]["primitives"][0]["mode"] = bad_mode
                self.assert_error(self.check((doc, binary)), ".mode is")

        # TRIANGLES (mode=4) with index count not divisible by 3 must fail; TRIANGLE_STRIP (5) passes.
        for mode, should_pass in ((4, False), (5, True)):
            with self.subTest(mode=mode):
                doc, binary = model()
                idx_bytes = struct.pack("<4H", 0, 1, 2, 0)
                offset = len(binary)
                binary += idx_bytes
                doc["bufferViews"].append({"buffer": 0, "byteOffset": offset, "byteLength": len(idx_bytes)})
                doc["accessors"].append({"bufferView": 1, "componentType": 5123, "count": 4, "type": "SCALAR"})
                doc["meshes"][0]["primitives"][0].update(indices=1, mode=mode)
                doc["buffers"][0]["byteLength"] = len(binary)
                report = self.check((doc, binary))
                if should_pass:
                    self.assertEqual(report["errors"], [])
                else:
                    self.assert_error(report, "not divisible by 3")

        # Indices with normalized=True must be rejected across all index componentTypes.
        for ct, fmt in ((5121, "<3B"), (5123, "<3H"), (5125, "<3I")):
            with self.subTest(norm_idx_ct=ct):
                doc, binary = model()
                idx_bytes = struct.pack(fmt, 0, 1, 2)
                offset = len(binary)
                binary += idx_bytes + bytes(-len(idx_bytes) % 4)
                doc["bufferViews"].append({"buffer": 0, "byteOffset": offset, "byteLength": len(idx_bytes)})
                doc["accessors"].append({
                    "bufferView": 1, "componentType": ct, "count": 3, "type": "SCALAR", "normalized": True,
                })
                doc["meshes"][0]["primitives"][0]["indices"] = 1
                doc["buffers"][0]["byteLength"] = len(binary)
                self.assert_error(self.check((doc, binary)), "indices must not be normalized")

        # FLOAT (5126) and UNSIGNED_INT (5125) accessors cannot have normalized=True.
        for ct, kind, raw in ((5126, "VEC2", struct.pack("<6f", 0, 0, 1, 0, 0, 1)),
                              (5125, "SCALAR", struct.pack("<3I", 0, 1, 2))):
            with self.subTest(non_norm_ct=ct):
                doc, binary = model()
                offset = len(binary)
                binary += raw
                doc["bufferViews"].append({"buffer": 0, "byteOffset": offset, "byteLength": len(raw)})
                doc["accessors"].append({
                    "bufferView": 1, "componentType": ct, "count": 3, "type": kind, "normalized": True,
                })
                if kind == "VEC2":
                    doc["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"] = 1
                doc["buffers"][0]["byteLength"] = len(binary)
                self.assert_error(self.check((doc, binary)), "normalized cannot be true")

    def test_morph_targets_skins_samplers_and_gltf_uri_traversal(self):
        # Morph targets: valid VEC3 FLOAT TANGENT passes; VEC4 TANGENT, missing bounds, non-FLOAT fail.
        doc, binary = model()
        delta_bytes = struct.pack("<9f", 0, 0, 0, 0, 0, 0, 0, 0, 0)
        offset = len(binary)
        binary += delta_bytes
        doc["bufferViews"].append({"buffer": 0, "byteOffset": offset, "byteLength": len(delta_bytes)})
        doc["accessors"].append({
            "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3",
            "min": [0, 0, 0], "max": [0, 0, 0],
        })
        doc["meshes"][0]["primitives"][0]["targets"] = [{"POSITION": 1, "TANGENT": 1}]
        doc["buffers"][0]["byteLength"] = len(binary)
        self.assertEqual(self.check((doc, binary))["errors"], [])

        # Missing POSITION bounds on morph target fails.
        bad_bounds = copy.deepcopy(doc)
        del bad_bounds["accessors"][1]["min"]
        self.assert_error(self.check((bad_bounds, binary)), "morph[0] POSITION has no finite bounds")

        # Non-FLOAT morph target fails.
        bad_ct = copy.deepcopy(doc)
        bad_ct["accessors"][1]["componentType"] = 5123
        bad_ct["bufferViews"][1]["byteLength"] = 18
        self.assert_error(self.check((bad_ct, binary)), "morph[0] POSITION expected FLOAT")

        # VEC4 morph TANGENT fails (glTF 2.0 morph TANGENT must be VEC3).
        bad_tan_doc, bad_tan_bin = model()
        tan4_bytes = struct.pack("<12f", *(0, 0, 1, 1) * 3)
        bad_tan_doc["bufferViews"].append({"buffer": 0, "byteOffset": len(bad_tan_bin), "byteLength": len(tan4_bytes)})
        bad_tan_bin += tan4_bytes
        bad_tan_doc["accessors"].append({"bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC4"})
        bad_tan_doc["meshes"][0]["primitives"][0]["targets"] = [{"TANGENT": 1}]
        bad_tan_doc["buffers"][0]["byteLength"] = len(bad_tan_bin)
        self.assert_error(self.check((bad_tan_doc, bad_tan_bin)), "expected VEC3")

        # Skin skeleton OOB and inverseBindMatrices componentType/normalized checks.
        skin_doc, skin_bin = avatar()
        ibm_bytes = struct.pack("<16f", *([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1])) * len(props.REQUIRED_BONES)
        skin_doc["bufferViews"].append({"buffer": 0, "byteOffset": len(skin_bin), "byteLength": len(ibm_bytes)})
        skin_bin += ibm_bytes
        skin_doc["accessors"].append({
            "bufferView": len(skin_doc["bufferViews"]) - 1, "componentType": 5126,
            "count": len(props.REQUIRED_BONES), "type": "MAT4",
        })
        ibm_idx = len(skin_doc["accessors"]) - 1
        skin_doc["skins"][0]["skeleton"] = 1
        skin_doc["skins"][0]["inverseBindMatrices"] = ibm_idx
        skin_doc["buffers"][0]["byteLength"] = len(skin_bin)
        self.assertEqual(self.check((skin_doc, skin_bin), "body.vrm")["errors"], [])

        oob_skel = copy.deepcopy(skin_doc)
        oob_skel["skins"][0]["skeleton"] = 999
        self.assert_error(self.check((oob_skel, skin_bin), "body.vrm"), "skins[0].skeleton")

        norm_ibm = copy.deepcopy(skin_doc)
        norm_ibm["accessors"][ibm_idx]["normalized"] = True
        self.assert_error(self.check((norm_ibm, skin_bin), "body.vrm"), "inverseBindMatrices expected FLOAT")

        int_ibm = copy.deepcopy(skin_doc)
        int_ibm["accessors"][ibm_idx]["componentType"] = 5123
        self.assert_error(self.check((int_ibm, skin_bin), "body.vrm"), "inverseBindMatrices expected FLOAT")

        # Texture sampler bounds.
        tex_doc, tex_bin = model()
        tex_doc["images"] = [{"uri": "data:image/png;base64,AA=="}]
        tex_doc["samplers"] = [{}]
        tex_doc["textures"] = [{"source": 0, "sampler": 0}]
        self.assertEqual(self.check((tex_doc, tex_bin))["errors"], [])
        tex_doc["textures"][0]["sampler"] = 1
        self.assert_error(self.check((tex_doc, tex_bin)), "textures[0].sampler")

        # External .gltf image and buffer URI path traversal, malformed IPv6, and ?/# checks.
        for bad_uri in ("../secret.png", "%2e%2e/secret.png", "a/../../secret.png",
                        "/etc/passwd", "C:\\secret.png", "file:///etc/passwd", "http://example.com/a.png",
                        "//[", "a#/../../../x.bin", "a?/../../../x.bin", "a#", "a?"):
            with self.subTest(bad_image_uri=bad_uri):
                gltf_doc, _ = model()
                gltf_doc["buffers"][0]["uri"] = "prop.bin"
                gltf_doc["images"] = [{"uri": bad_uri}]
                self.assert_error(self.check(json.dumps(gltf_doc).encode(), "prop.gltf"), "escapes the asset directory")
            with self.subTest(bad_buffer_uri=bad_uri):
                gltf_doc, _ = model()
                gltf_doc["buffers"][0]["uri"] = bad_uri
                self.assert_error(self.check(json.dumps(gltf_doc).encode(), "prop.gltf"), "escapes the asset directory")

        safe_gltf, _ = model()
        safe_gltf["buffers"][0]["uri"] = "sub/prop.bin"
        safe_gltf["images"] = [{"uri": "textures/albedo.png"}]
        self.assertEqual(self.check(json.dumps(safe_gltf).encode(), "prop.gltf")["errors"], [])

    def test_run_validator_rejects_duplicate_keys_and_non_finite_json(self):
        self.which.return_value = str(self.root / "bin" / "gltf_validator")
        prop = self.root / "prop.glb"
        prop.write_bytes(pack(*model()))
        for bad_stdout in (
            '{"issues":{"numErrors":1,"numErrors":0,"numWarnings":0}}',
            '{"issues":{"numErrors":NaN,"numWarnings":0}}',
        ):
            with self.subTest(bad_stdout=bad_stdout):
                self.run_cli.return_value = subprocess.CompletedProcess([], 0, bad_stdout, "")
                self.assertEqual(self.main(prop), 2)


if __name__ == "__main__":
    unittest.main()
