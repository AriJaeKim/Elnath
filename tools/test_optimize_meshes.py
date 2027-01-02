"""Offline mesh tool tests. gltfpack is replaced, never run."""

from contextlib import redirect_stderr, redirect_stdout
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
import optimize_meshes as tool
import validate_props as props
sys.path.pop(0)

AVATARS = Path(__file__).resolve().parents[1] / "assets/avatars"
REAL_WHICH = shutil.which


def glb(indices=(0, 1, 2, 2, 1, 3), vertices=4, masks=tool.SOFT_MASKS, level=0.5, edit=None,
        order=None, changes=None, images=(), motion=None):
    """A skinned, morphed quad with soft masks and valid VRM 1.0 data."""
    extra_bones = [name for name in props.REQUIRED_BONES if name != "hips"]
    nodes = [dict(name="hips"), dict(name="body", mesh=0, skin=0)] + [
        dict(name=name) for name in extra_bones
    ]
    human_bones = {"hips": {"node": 0}, **{name: {"node": i + 2} for i, name in enumerate(extra_bones)}}
    doc = dict(
        asset=dict(version="2.0", copyright="CC0-1.0"), extensionsUsed=["VRMC_vrm"],
        extensions=dict(VRMC_vrm=dict(
            specVersion="1.0",
            meta=dict(
                name="Test", authors=["Elnath"], licenseUrl=props.VRM_LICENSE_URL,
                avatarPermission="everyone", commercialUsage="corporation",
                creditNotation="unnecessary", modification="allowModificationRedistribution",
                allowRedistribution=True, allowExcessivelyViolentUsage=False,
                allowExcessivelySexualUsage=False, allowPoliticalOrReligiousUsage=False,
                allowAntisocialOrHateUsage=False,
            ),
            humanoid=dict(humanBones=human_bones),
        )),
        nodes=nodes,
        skins=[dict(joints=[0])], materials=[dict(name="skin")],
        accessors=[], bufferViews=[])
    blob = bytearray()

    def add(data, count, component, kind, **bounds):
        doc["bufferViews"].append(dict(buffer=0, byteOffset=len(blob), byteLength=len(data)))
        blob.extend(data + bytes(-len(data) % 4))
        doc["accessors"].append(dict(
            bufferView=len(doc["bufferViews"]) - 1, count=count, componentType=component, type=kind,
            **bounds))
        return len(doc["accessors"]) - 1

    def column(name, make_row, component=tool.FLOAT):
        rows = [make_row(i) for i in range(vertices)]
        if changes and name in changes:
            rows[0] = changes[name]
        width = len(rows[0])
        fmt = f"<{width}" + ("H" if component == 5123 else "f")
        data = b"".join(struct.pack(fmt, *rows[i]) for i in (order or range(vertices)))
        bounds = (dict(min=list(map(min, zip(*rows))), max=list(map(max, zip(*rows))))
                  if name in ("POSITION", "delta") else {})
        return add(data, vertices, component, "SCALAR" if width == 1 else f"VEC{width}", **bounds)

    attributes = dict(POSITION=column("POSITION", lambda i: (i % 2, i // 2, 0)),
                      NORMAL=column("NORMAL", lambda i: (0, 0, 1)),
                      TEXCOORD_0=column("TEXCOORD_0", lambda i: (i % 2, i // 2)),
                      WEIGHTS_0=column("WEIGHTS_0", lambda i: (1, 0, 0, 0)),
                      JOINTS_0=column("JOINTS_0", lambda i: (0, 0, 0, 0), 5123))
    attributes.update((name, column(name, lambda i: (level,))) for name in sorted(masks))
    delta = column("delta", lambda i: (0, 0, i * .1))
    part = dict(attributes=attributes, material=0, targets=[dict(POSITION=delta)],
                indices=add(struct.pack(f"<{len(indices)}H", *indices), len(indices), 5123, "SCALAR"))
    doc["meshes"] = [dict(primitives=[part])]
    if motion is not None:
        times = add(struct.pack("<2f", 0, 1), 2, tool.FLOAT, "SCALAR", min=[0], max=[1])
        offsets = add(struct.pack("<6f", 0, 0, 0, motion, 0, 0), 2, tool.FLOAT, "VEC3")
        doc["animations"] = [dict(samplers=[dict(input=times, output=offsets)],
                                  channels=[dict(sampler=0, target=dict(node=0, path="translation"))])]
    if images:
        doc["images"] = []
        doc["samplers"] = [dict(wrapS=10497)]
        doc["textures"] = []
        for i, data in enumerate(images):
            doc["images"].append(dict(bufferView=len(doc["bufferViews"]), mimeType="image/png"))
            doc["bufferViews"].append(dict(buffer=0, byteOffset=len(blob), byteLength=len(data)))
            blob.extend(data + bytes(-len(data) % 4))
            doc["textures"].append(dict(source=i, sampler=0))
    doc["buffers"] = [dict(byteLength=len(blob))]
    if edit:
        edit(doc)
    text = json.dumps(doc).encode()
    text += b" " * (-len(text) % 4)
    return (struct.pack("<4sIIII", b"glTF", 2, 28 + len(text) + len(blob), len(text), tool.GLB_JSON)
            + text + struct.pack("<II", len(blob), tool.GLB_BIN) + bytes(blob))


class MeshTool(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.source = self.root / "body.vrm"
        self.output = self.root / "packed.vrm"

    def run_cli(self, *args, **model):
        self.source.write_bytes(glb(**model))
        before = self.source.read_bytes()
        out, self.log = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(self.log):
            code = tool.main([*map(str, args), str(self.source)])
        self.assertEqual(self.source.read_bytes(), before)
        self.reports = json.loads(out.getvalue())
        return code

    def pack(self, *args, source=None, **model):
        """Runs --optimize on `source` with a gltfpack that writes `model`."""
        def fake(command, **_):
            self.command = command
            Path(command[command.index("-o") + 1]).write_bytes(glb(**model))
            return subprocess.CompletedProcess(command, 0, "", "")
        with patch("shutil.which", return_value=str(self.root / "gltfpack")), \
                patch("subprocess.run", side_effect=fake):
            return self.run_cli("--optimize", "--output", self.output, *args, **source or {})

    def test_reports_the_mesh(self):
        self.assertEqual(self.run_cli(), 0)
        report, = self.reports
        self.assertEqual((report["triangles"], report["vertices"]), (2, 4))
        self.assertEqual((report["acmr"], report["atvr"]), (2.0, 1.0))
        self.assertEqual([report[f"{k}_primitives"] for k in ("skinned", "morph", "soft")], [1] * 3)
        self.assertEqual((report["extensions"], report["faults"]), (["VRMC_vrm"], []))

    def test_cache_is_first_in_first_out(self):
        full = list(range(tool.CACHE_VERTICES))
        self.assertEqual(tool.misses(full + full), tool.CACHE_VERTICES)
        # Reading vertex 0 again does not keep it: the next new vertex evicts it.
        self.assertEqual(tool.misses(full + [0, 99, 0]), tool.CACHE_VERTICES + 2)

    def test_check_finds_faults(self):
        def short(doc):
            doc["accessors"][doc["meshes"][0]["primitives"][0]["targets"][0]["POSITION"]]["count"] = 3
        for model, words in [
            (dict(indices=(0, 1, 4)), "past 4 vertices"),
            (dict(indices=(0, 1)), "do not form triangles"),
            (dict(masks=tool.SOFT_MASKS - {"_SOFT_BELLY"}), "_SOFT_BELLY"),
            (dict(level=1.5), "leaves 0..1"),
            (dict(level=float("nan")), "leaves 0..1"),
            (dict(edit=short), "morph target 0"),
        ]:
            with self.subTest(words):
                self.assertEqual(self.run_cli("--check", **model), 1)
                self.assertIn(words, " ".join(self.reports[0]["faults"]))
                self.assertEqual(self.run_cli(**model), 0)
        self.assertEqual(self.run_cli("--check"), 0)
        self.assertEqual(self.run_cli("--check", masks=()), 0)

    def test_broken_files_do_not_raise(self):
        def outside(doc):
            doc["bufferViews"][-1]["byteOffset"] = 1 << 30
        self.assertEqual(self.run_cli("--check", edit=outside), 2)
        self.assertIn("out of bounds", self.log.getvalue())
        whole = glb()
        for data in (b"", b"glTF", whole[:40], whole[:-4]):
            self.output.write_bytes(data)
            with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                self.assertEqual(tool.main([str(self.output)]), 2)

    def test_optimize_keeps_a_complete_result(self):
        self.assertEqual(self.pack(indices=(2, 1, 3, 0, 1, 2)), 0)
        self.assertEqual(self.output.read_bytes(), glb(indices=(2, 1, 3, 0, 1, 2)))
        self.assertEqual(len(self.reports), 2)
        self.assertTrue(set(tool.GLTFPACK_FLAGS) <= set(self.command))
        self.assertNotIn(str(self.source), self.command)

    def test_blended_overlapping_faces_keep_draw_order(self):
        def blend(doc):
            doc["materials"][0].update(alphaMode="BLEND")
        # Both triangles cover the bottom edge and overlap below the diagonals.
        source = dict(edit=blend, indices=(0, 1, 2, 0, 1, 3))
        self.assertEqual(self.pack(source=source, edit=blend, indices=(0, 1, 3, 0, 1, 2)), 2)
        self.assertFalse(self.output.exists())
        self.assertEqual(self.pack(source=source, edit=blend, indices=(1, 2, 0, 1, 3, 0)), 0)

    def test_bone_transforms_hierarchy_and_scene_roots(self):
        def rig(doc):
            root_idx = len(doc["nodes"])
            other_idx = root_idx + 1
            doc["nodes"].extend([dict(name="root", children=[0]), dict(name="other")])
            doc.update(scene=0, scenes=[dict(nodes=[1, root_idx, other_idx]), dict(nodes=[1])])

        def reparent(doc):
            doc["nodes"][-1]["children"] = doc["nodes"][-2].pop("children")

        for change in (
            lambda d: d["nodes"][0].update(translation=[0, 1, 0]),
            lambda d: d["nodes"][0].update(rotation=[1, 0, 0, 0]),
            lambda d: d["nodes"][0].update(scale=[2, 1, 1]),
            lambda d: d["nodes"][0].update(matrix=[2, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]),
            reparent, lambda d: d.update(scene=1), lambda d: d["scenes"][0]["nodes"].pop(),
        ):
            with self.subTest(change=change):
                self.assertEqual(self.pack(source=dict(edit=rig), edit=lambda d: (rig(d), change(d))), 2)
                self.assertFalse(self.output.exists())
        self.assertEqual(self.pack(edit=lambda d: d["nodes"][0].update(
            translation=[0, 0, 0], rotation=[0, 0, 0, 1], scale=[1, 1, 1])), 0)

    def test_node_constraint_extras_and_camera_survive_packing(self):
        def rig(doc):
            doc["extensionsUsed"].append("VRMC_node_constraint")
            rotation = dict(source=1, weight=1)
            constraint = dict(specVersion="1.0", constraint=dict(rotation=rotation))
            doc["nodes"][0].update(extensions=dict(VRMC_node_constraint=constraint),
                                   extras=dict(role="root"), camera=0)
            doc["cameras"] = [dict(type="perspective", perspective=dict(yfov=1, znear=0.1))]

        def change_weight(node):
            node["extensions"]["VRMC_node_constraint"]["constraint"]["rotation"]["weight"] = 0.5

        for change in (change_weight, lambda n: n.pop("extras"), lambda n: n.pop("camera")):
            with self.subTest(change=change):
                def packed(doc):
                    rig(doc)
                    change(doc["nodes"][0])
                self.assertEqual(self.pack(source=dict(edit=rig), edit=packed), 2)
                self.assertFalse(self.output.exists())

    def test_primitive_extensions_and_target_names_survive_packing(self):
        def metadata(doc):
            part = doc["meshes"][0]["primitives"][0]
            part.update(extensions=dict(EXT_example=dict(slot=1)), extras=dict(targetNames=["blink"]))
            return part

        for key in ("extensions", "extras"):
            with self.subTest(key=key):
                self.assertEqual(self.pack(source=dict(edit=metadata),
                                           edit=lambda d: metadata(d).pop(key)), 2)
                self.assertFalse(self.output.exists())

    def test_image_bytes_textures_and_samplers(self):
        images = (b"red!", b"blue")
        for packed in (dict(images=images[::-1]),
                       dict(images=images, edit=lambda d: d["textures"].reverse()),
                       dict(images=images, edit=lambda d: d["samplers"][0].update(wrapS=33071))):
            with self.subTest(packed=packed):
                self.assertEqual(self.pack(source=dict(images=images), **packed), 2)
                self.assertFalse(self.output.exists())

    def test_target_names_cannot_swap(self):
        def names(doc, labels):
            mesh = doc["meshes"][0]
            mesh["primitives"][0]["targets"].append(dict(POSITION=0))
            mesh["extras"] = dict(targetNames=labels)
        self.assertEqual(self.pack(source=dict(edit=lambda d: names(d, ["blink", "smile"])),
                                   edit=lambda d: names(d, ["smile", "blink"])), 2)
        self.assertFalse(self.output.exists())

    def test_animation_channels_and_sampler_values(self):
        def retarget(doc):
            doc["animations"][0]["channels"][0]["target"]["node"] = 1
        for packed in (dict(motion=2), dict(motion=1, edit=retarget)):
            self.assertEqual(self.pack(source=dict(motion=1), **packed), 2)
            self.assertFalse(self.output.exists())

        def renumber(doc):
            sampler = doc["animations"][0]["samplers"][0]
            doc["accessors"].append(doc["accessors"][sampler["output"]])
            sampler.update(output=len(doc["accessors"]) - 1, interpolation="LINEAR")
        self.assertEqual(self.pack(source=dict(motion=1), motion=1, edit=renumber), 0)

    def test_shared_animation_accessors_are_digested_once_per_document(self):
        def share(doc):
            animation = doc["animations"][0]
            animation["samplers"] *= 128
            doc["animations"].append(animation)

        self.source.write_bytes(glb(motion=1, edit=share))
        doc, _ = tool.load(self.source)
        shared = doc["animations"][0]["samplers"][0]
        with patch.object(tool, "values", wraps=tool.values) as decode:
            animations = tool.contract(self.source)["animations"]
        for index in (shared["input"], shared["output"]):
            self.assertEqual(sum(call.args[2] == index for call in decode.call_args_list), 1)
        expected = hashlib.sha256(struct.pack("=6f", 0, 0, 0, 1, 0, 0)).hexdigest()
        self.assertEqual(json.loads(animations[1])["samplers"][-1]["output"][-1], expected)

    def test_metadata_types_and_cameras_are_preserved(self):
        """Python says True == 1, so a plain comparison would miss each of these."""
        def author(value, scale=1):
            def edit(doc):
                part = doc["meshes"][0]["primitives"][0]
                doc["extensions"]["VRMC_vrm"]["flag"] = value
                doc["materials"][0]["extras"] = dict(flag=value)
                part["extras"] = doc["meshes"][0]["extras"] = dict(flag=value)
                doc["nodes"][0].update(extras=dict(deep=[dict(flag=value)]), scale=[scale] * 3)
                doc["cameras"] = [dict(type="perspective", extras=dict(flag=value),
                                       perspective=dict(yfov=1, znear=.1))]
            return edit

        source = dict(edit=author(True))
        self.assertEqual(self.pack(source=source, edit=author(1)), 2)
        for words in ("VRM data", "materials", "mesh metadata", "primitive metadata",
                      "node metadata", "cameras"):
            self.assertIn(words, self.log.getvalue())
        self.assertFalse(self.output.exists())

        def refocus(doc):
            author(True)(doc)
            doc["cameras"][0]["perspective"]["yfov"] = 2
        self.assertEqual(self.pack(source=source, edit=refocus), 2)
        self.assertIn("gltfpack changed cameras.", self.log.getvalue())
        # 1 and 1.0 are the same JSON number.
        self.assertEqual(self.pack(source=source, edit=author(True, scale=1.0)), 0)

    def refuses(self, words, edit, source=None, **model):
        """The packed file is not kept, and the log says why."""
        self.assertEqual(self.pack(source=dict(edit=source, **model), edit=edit, **model), 2)
        self.assertIn(words, self.log.getvalue())
        self.assertFalse(self.output.exists())

    def test_mesh_names_and_extensions_survive_packing(self):
        """The client finds each eye by mesh name, so a renamed one stops winking."""
        def eyes(*names, extension=1):
            def edit(doc):
                mesh = doc["meshes"][0]
                doc["meshes"] = [dict(mesh, name=name, extensions=dict(EXT_note=extension))
                                 for name in names]
                doc["nodes"].append(dict(name="other", mesh=1, skin=0))
            return edit
        source = eyes("Eye_L", "Eye_R")
        for changed in (eyes("Eye_R", "Eye_L"), eyes("mesh0", "mesh1"), eyes("Eye_L", None),
                        eyes("Eye_L", "Eye_R", extension=2), eyes("Eye_L", "Eye_R", extension=True)):
            self.refuses("gltfpack changed mesh metadata.", changed, source)
        self.assertEqual(self.pack(source=dict(edit=source), edit=source), 0)

    def test_vertex_schema_and_skins_keep_json_types(self):
        def column(value):
            def edit(doc):
                part = doc["meshes"][0]["primitives"][0]
                doc["accessors"][part["attributes"]["JOINTS_0"]]["normalized"] = value
            return edit

        def skin(**fields):
            return lambda doc: doc["skins"][0].update(fields)

        for source, changed, words in [
            (column(True), column(1), "normalized flag"),
            (column(False), column(0), "normalized flag"),
            (column(True), column(False), "mesh geometry"),
            (skin(skeleton=1), skin(skeleton=True), "skeleton True"),
            (skin(skeleton=0), skin(skeleton=False), "skeleton False"),
            (skin(skeleton=1), skin(skeleton=99), "skeleton 99"),
            (skin(skeleton=1), skin(skeleton=None), "skeleton None"),
            (skin(skeleton=1), skin(skeleton=0), "changed skins"),
            (skin(skeleton=1), skin(), "changed skins"),
            (skin(extras=dict(a=True)), skin(extras=dict(a=1)), "changed skins"),
        ]:
            with self.subTest(words=words):
                self.refuses(words, changed, source)

        def buffer(doc):
            doc["bufferViews"][-1]["buffer"] = False
        self.refuses("image is out of bounds", buffer, images=(b"red!",))

    def test_skin_mesh_asset_and_root_metadata_survive_packing(self):
        for words, find, keys in [
            ("skins", lambda doc: doc["skins"][0], ("extensions", "extras")),
            ("mesh metadata", lambda doc: doc["meshes"][0], ("extensions", "extras")),
            ("asset metadata", lambda doc: doc["asset"], ("extensions", "extras")),
            ("root extras", lambda doc: doc, ("extras",)),
        ]:
            for key in keys:
                def write(value, find=find, key=key):
                    return lambda doc: find(doc).update({key: dict(EXT_note=dict(flag=value))})

                def drop(doc):
                    """Loses the field, as a packer that does not know it would."""
                for value, changed in [(True, drop), (False, drop), (True, write(1)),
                                       (False, write(0)), (0, write(False)), (True, write(False))]:
                    with self.subTest(words=words, key=key, value=value):
                        self.refuses(f"gltfpack changed {words}.", changed, write(value))
                self.assertEqual(self.pack(source=dict(edit=write(True)), edit=write(True)), 0)
                self.output.unlink()

    def test_an_explicit_null_is_not_an_absent_field(self):
        for words, find, keys in [
            ("skins", lambda doc: doc["skins"][0], ("extensions", "extras")),
            ("node metadata", lambda doc: doc["nodes"][0], ("extensions", "extras", "camera")),
            ("mesh metadata", lambda doc: doc["meshes"][0], ("name", "extensions", "extras")),
            ("primitive metadata", lambda doc: doc["meshes"][0]["primitives"][0],
             ("extensions", "extras")),
            ("asset metadata", lambda doc: doc["asset"], ("extensions", "extras")),
            ("root extras", lambda doc: doc, ("extras",)),
        ]:
            for key in keys:
                def null(doc, find=find, key=key):
                    find(doc)[key] = None

                def absent(doc, find=find, key=key):
                    find(doc).pop(key, None)
                with self.subTest(words=words, key=key):
                    self.refuses(f"gltfpack changed {words}.", absent, null)
                    self.refuses(f"gltfpack changed {words}.", null, absent)

    def test_every_accessor_normalized_flag_is_a_boolean(self):
        def bind(doc):
            """Reuse the first 64 bytes of the BIN chunk for one MAT4 bind matrix."""
            doc["bufferViews"].append(dict(buffer=0, byteOffset=0, byteLength=64))
            doc["accessors"].append(dict(bufferView=len(doc["bufferViews"]) - 1, count=1,
                                         componentType=tool.FLOAT, type="MAT4"))
            doc["skins"][0]["inverseBindMatrices"] = len(doc["accessors"]) - 1

        for name, find in [
            ("indices", lambda doc: doc["meshes"][0]["primitives"][0]["indices"]),
            ("input", lambda doc: doc["animations"][0]["samplers"][0]["input"]),
            ("output", lambda doc: doc["animations"][0]["samplers"][0]["output"]),
            ("inverseBindMatrices", lambda doc: doc["skins"][0]["inverseBindMatrices"]),
        ]:
            def flag(value, find=find):
                def edit(doc):
                    bind(doc)
                    doc["accessors"][find(doc)]["normalized"] = value
                return edit
            for value in (0, 1, None):
                with self.subTest(name=name, value=value):
                    self.refuses(f"{name} has a normalized flag that is not a boolean",
                                 flag(value), flag(False), motion=1)
            self.assertEqual(self.pack(source=dict(edit=bind, motion=1), edit=flag(False), motion=1), 0)
            self.output.unlink()

    def test_required_bounds_survive_packing(self):
        """The bytes stay the same, so only the bounds can tell these files apart."""
        def bound(find, **fields):
            def edit(doc):
                row = doc["accessors"][find(doc)]
                for key, value in fields.items():
                    row.pop(key) if value is None else row.update({key: value})
            return edit

        def part(doc):
            return doc["meshes"][0]["primitives"][0]
        for name, find, wrong in [
            ("POSITION", lambda doc: part(doc)["attributes"]["POSITION"], [0, 0, 1]),
            ("morph target 0 POSITION", lambda doc: part(doc)["targets"][0]["POSITION"], [0, 0, 1]),
            ("input", lambda doc: doc["animations"][0]["samplers"][0]["input"], [.5]),
        ]:
            for fields, words in [
                (dict(min=None), "has no valid min and max"),
                (dict(max=None), "has no valid min and max"),
                (dict(max=[True] * len(wrong)), "has no valid min and max"),
                (dict(min=wrong[1:]), "has no valid min and max"),
                (dict(min=wrong), "do not match its data"),
                (dict(max=wrong), "do not match its data"),
            ]:
                with self.subTest(name=name, fields=fields):
                    self.refuses(f"{name} has ", bound(find, **fields), motion=1)
                    self.assertIn(words, self.log.getvalue())

    def test_data_uri_compares_decoded_image_content(self):
        def inline(doc):
            doc["images"] = [dict(uri="data:image/png;base64,cmVkIQ==")]
        def embedded(doc):
            doc.pop("textures")
            doc.pop("samplers")
        self.assertEqual(self.pack(source=dict(images=(b"red!",), edit=embedded), edit=inline), 0)

    def test_lossless_cache_and_vertex_reorder_with_cyclic_rotation(self):
        # New indices name old vertices (1, 3, 2) and (0, 1, 2).
        self.assertEqual(self.pack(order=(2, 1, 3, 0), indices=(1, 2, 0, 3, 1, 0)), 0)
        self.assertTrue(self.output.exists())

    def test_optimize_rejects_same_count_changes_to_vertex_records(self):
        for name, value in [
            ("POSITION", (0, 0, .01)), ("NORMAL", (0, 1, 0)), ("TEXCOORD_0", (.5, .5)),
            ("WEIGHTS_0", (.75, .25, 0, 0)), ("JOINTS_0", (1, 0, 0, 0)),
            ("delta", (.01, 0, 0)), *((name, (.25,)) for name in sorted(tool.SOFT_MASKS)),
        ]:
            with self.subTest(name=name):
                self.assertEqual(self.pack(changes={name: value}), 2)
                self.assertIn("mesh geometry", self.log.getvalue())
                self.assertFalse(self.output.exists())

    def test_optimize_rejects_topology_winding_and_multiplicity_changes(self):
        for indices in ((0, 1, 3, 0, 3, 2), (0, 2, 1, 2, 1, 3), (0, 1, 2, 0, 1, 2)):
            with self.subTest(indices=indices):
                self.assertEqual(self.pack(indices=indices), 2)
                self.assertIn("mesh geometry", self.log.getvalue())
                self.assertFalse(self.output.exists())

    def test_optimize_rejects_attribute_reassignment_and_unused_vertex_change(self):
        def swap(doc):
            part = doc["meshes"][0]["primitives"][0]
            attr = part["attributes"]
            attr["POSITION"], part["targets"][0]["POSITION"] = part["targets"][0]["POSITION"], attr["POSITION"]
        self.assertEqual(self.pack(edit=swap), 2)
        self.assertFalse(self.output.exists())
        self.assertEqual(self.pack(source=dict(indices=(1, 2, 3)), indices=(1, 2, 3),
                                   changes={"_SOFT_BELLY": (.25,)}), 2)
        self.assertFalse(self.output.exists())

    def test_optimize_drops_a_lossy_result(self):
        def renumbered(doc):
            doc["nodes"].reverse()
        for model, words in [
            (dict(edit=lambda doc: doc.pop("extensions")), "VRM data"),
            (dict(edit=renumbered), "node names"),
            (dict(edit=lambda doc: doc["meshes"][0]["primitives"][0].pop("targets")), "morph"),
            (dict(edit=lambda doc: doc["asset"].pop("copyright")), "licence"),
            (dict(masks=()), "attributes"),
            (dict(indices=(0, 1, 9)), "broken"),
        ]:
            with self.subTest(words):
                self.assertEqual(self.pack(**model), 2)
                self.assertIn(words, self.log.getvalue())
                self.assertFalse(self.output.exists())

    def test_optimize_needs_gltfpack_and_a_new_file(self):
        with patch("shutil.which", return_value=None):
            self.assertEqual(self.run_cli("--optimize", "--output", self.output), 2)
        self.assertIn("not installed", self.log.getvalue())
        self.output.write_bytes(b"mine")
        self.assertEqual(self.pack(), 2)
        self.assertEqual(self.output.read_bytes(), b"mine")
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            tool.main(["--optimize", str(self.source)])

    def test_bundled_aster_is_sound(self):
        report = tool.inspect(AVATARS / "traveler-layered.vrm")
        self.assertEqual((report["triangles"], report["faults"]), (75_776, []))
        self.assertIn("VRMC_vrm", report["extensions"])

    def test_values_rejects_negative_offsets_and_indices(self):
        def neg_acc_offset(doc):
            doc["accessors"][-1]["byteOffset"] = -4

        def neg_accessor_idx(doc):
            doc["meshes"][0]["primitives"][0]["indices"] = -1

        def neg_bv_idx(doc):
            doc["accessors"][-1]["bufferView"] = -1

        for edit, words in (
            (neg_acc_offset, "out of bounds"),
            (neg_accessor_idx, "out of bounds"),
            (neg_bv_idx, "invalid bufferView"),
        ):
            with self.subTest(edit=edit.__name__):
                self.assertEqual(self.run_cli("--check", edit=edit), 2)
                self.assertIn(words, self.log.getvalue())

    def test_contract_catches_per_primitive_drop_reorder_and_renumber(self):
        def two_prims(doc):
            part = json.loads(json.dumps(doc["meshes"][0]["primitives"][0]))
            doc["meshes"][0]["primitives"].append(part)
            doc["materials"].append(dict(name="cloth"))
            doc["nodes"].append(dict(name="hips"))
            doc["extensionsRequired"] = ["VRMC_vrm"]

        def drop_second_morph(doc):
            two_prims(doc)
            doc["meshes"][0]["primitives"][1].pop("targets")

        def drop_second_soft(doc):
            two_prims(doc)
            doc["meshes"][0]["primitives"][1]["attributes"].pop("_SOFT_BELLY")

        def reorder_materials(doc):
            two_prims(doc)
            doc["materials"].reverse()

        def drop_required_ext(doc):
            two_prims(doc)
            doc.pop("extensionsRequired")

        def renumber_same_name_joint(doc):
            two_prims(doc)
            doc["skins"][0]["joints"] = [len(doc["nodes"]) - 1]

        for edit, words in (
            (drop_second_morph, "morph targets"),
            (drop_second_soft, "attributes"),
            (reorder_materials, "materials"),
            (drop_required_ext, "extensions"),
            (renumber_same_name_joint, "skins"),
        ):
            with self.subTest(words=words):
                self.source.write_bytes(glb(edit=two_prims))

                def fake(command, _edit=edit, **_):
                    Path(command[command.index("-o") + 1]).write_bytes(glb(edit=_edit))
                    return subprocess.CompletedProcess(command, 0, "", "")

                out, log = io.StringIO(), io.StringIO()
                with patch("shutil.which", return_value=str(self.root / "gltfpack")), \
                        patch("subprocess.run", side_effect=fake), \
                        redirect_stdout(out), redirect_stderr(log):
                    code = tool.main(["--optimize", "--output", str(self.output), str(self.source)])
                self.assertEqual(code, 2)
                self.assertIn(words, log.getvalue())
                self.assertFalse(self.output.exists())

    def test_binary_in_cwd_is_ignored(self):
        with patch("shutil.which", return_value=str(Path.cwd() / "gltfpack")):
            self.assertIsNone(tool.find_binary("gltfpack"))
            self.assertIsNotNone(tool.find_binary("./gltfpack"))

    def test_avatar_budget_report_and_enforcement(self):
        # Use lod2_far (warn=16,000, fail=25,000) with fast synthetic VRMs.
        pass_indices = (0, 1, 2) * 16_000
        warn_indices = (0, 1, 2) * 20_000
        fail_indices = (0, 1, 2) * 25_001

        # Backward compatibility: default --check ignores avatar budget unless --enforce-avatar-budget is set.
        self.assertEqual(self.run_cli("--check", indices=fail_indices), 0)
        self.assertEqual(self.reports[0]["faults"], [])

        # Pass case under --enforce-avatar-budget and --budget-report (JSON).
        self.source.write_bytes(glb(indices=pass_indices))
        out, log = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(log):
            code = tool.main([
                "--check", "--budget-report", "--enforce-avatar-budget",
                "--avatar-tier", "lod2_far", str(self.source),
            ])
        self.assertEqual(code, 0)
        payload = json.loads(out.getvalue())
        self.assertEqual((payload["tier"], payload["enforced"]), ("lod2_far", True))
        self.assertIn("hero_lod0", payload["policy"])
        self.assertEqual(payload["files"][0]["avatar_budget"]["status"], "pass")

        # Warn case exits 0 and emits budget_warnings in both JSON and text formats.
        self.source.write_bytes(glb(indices=warn_indices))
        out, log = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(log):
            code = tool.main([
                "--budget-report", "--budget-format", "text",
                "--enforce-avatar-budget", "--avatar-tier", "lod2_far", str(self.source),
            ])
        self.assertEqual(code, 0)
        self.assertIn("avatar_budget[lod2_far]: WARN 20,000 tris", out.getvalue())
        self.assertIn("warning: avatar triangle budget (lod2_far)", out.getvalue())

        # Fail case: --budget-report alone exits 0; --enforce-avatar-budget exits 1.
        self.source.write_bytes(glb(indices=fail_indices))
        out, log = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(log):
            code_report = tool.main([
                "--budget-report", "--budget-format", "text",
                "--avatar-tier", "lod2_far", str(self.source),
            ])
        self.assertEqual(code_report, 0)
        self.assertIn("avatar_budget[lod2_far]: FAIL 25,001 tris", out.getvalue())

        out, log = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(log):
            code_fail = tool.main([
                "--enforce-avatar-budget", "--avatar-tier", "lod2_far", str(self.source),
            ])
        self.assertEqual(code_fail, 1)
        reports = json.loads(out.getvalue())
        self.assertEqual(reports[0]["avatar_budget"]["status"], "fail")
        self.assertTrue(any("avatar triangle budget" in f for f in reports[0]["faults"]))

        # Plain non-VRM GLB is not_applicable and passes even above fail limit.
        prop = self.root / "prop.glb"
        prop.write_bytes(glb(
            indices=fail_indices,
            edit=lambda doc: (doc.pop("extensionsUsed"), doc.pop("extensions")),
        ))
        out, log = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(log):
            code_prop = tool.main([
                "--enforce-avatar-budget", "--avatar-tier", "lod2_far", str(prop),
            ])
        self.assertEqual(code_prop, 0)
        self.assertEqual(json.loads(out.getvalue())[0]["avatar_budget"]["status"], "not_applicable")

    def test_optimize_enforces_the_budget_on_the_packed_file_only(self):
        # lod2_far fails above 25,000 triangles.
        over, under = (0, 1, 2) * 25_001, (0, 1, 2) * 16_000
        enforce = ("--enforce-avatar-budget", "--avatar-tier", "lod2_far")

        # VRM 0.x is only recognizable by its suffix, which gltfpack never sees.
        def vrm0(doc):
            doc["extensionsUsed"] = ["VRM"]
            doc["extensions"] = dict(VRM={})

        for edit in (None, vrm0):
            with self.subTest(edit=edit):
                source = dict(indices=over, edit=edit)
                self.assertEqual(self.pack(*enforce, source=source, indices=over, edit=edit), 1)
                self.assertFalse(self.output.exists())
                self.assertEqual(self.reports[1]["avatar_budget"]["status"], "fail")
                self.assertIn("Nothing was written.", self.reports[1]["faults"])

                # Dropping faces cannot be used to meet a budget in lossless mode.
                self.assertEqual(self.pack(*enforce, source=source, indices=under, edit=edit), 2)
                self.assertFalse(self.output.exists())
                self.assertEqual(self.pack(*enforce, source=dict(indices=under, edit=edit),
                                           indices=under, edit=edit), 0)
                self.assertEqual(self.output.read_bytes(), glb(indices=under, edit=edit))
                before, after = self.reports
                self.assertEqual((before["avatar_budget"]["status"], before["faults"]), ("pass", []))
                self.assertEqual((after["avatar_budget"]["status"], after["faults"]), ("pass", []))
                self.assertEqual(after["file"], str(self.output))
                self.output.unlink()

        # Without enforcement the same oversized result is kept.
        self.assertEqual(self.pack(source=dict(indices=over), indices=over), 0)
        self.assertTrue(self.output.exists())

    def test_budget_format_needs_a_budget_report(self):
        self.source.write_bytes(glb())
        for style in ("json", "text"):
            log = io.StringIO()
            with redirect_stderr(log), self.assertRaises(SystemExit) as stop:
                tool.main(["--budget-format", style, str(self.source)])
            self.assertEqual(stop.exception.code, 2)
            self.assertIn("--budget-format needs --budget-report", log.getvalue())

    def test_strips_and_fans_count_like_validate_props(self):
        quad = (0, 1, 2, 3)
        for mode, indices, triangles in [
            (4, quad[:3], 1), (5, quad, 2), (6, quad, 2), (5, quad * 3, 10),
            (5, quad[:2], 0), (6, quad[:1], 0), (1, quad, 0),
        ]:
            with self.subTest(mode=mode, indices=indices):
                def edit(doc, mode=mode):
                    doc["meshes"][0]["primitives"][0]["mode"] = mode
                self.assertEqual(self.run_cli("--check", indices=indices, edit=edit), 0)
                self.assertEqual(self.reports[0]["triangles"], triangles)
                self.assertEqual(props.check_file(self.source)["counts"]["triangles"], triangles)

        # Without indices the vertices count.
        def bare(doc):
            part = doc["meshes"][0]["primitives"][0]
            part["mode"] = 5
            del part["indices"]
        self.assertEqual(self.run_cli("--check", edit=bare), 0)
        self.assertEqual(self.reports[0]["triangles"], 2)
        self.assertEqual(props.check_file(self.source)["counts"]["triangles"], 2)

    def test_bundled_avatars_budget_audit(self):
        traveler = AVATARS / "traveler-layered.vrm"
        yura = AVATARS / "yura.vrm"
        out, log = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(log):
            code = tool.main([
                "--check", "--budget-report", "--enforce-avatar-budget",
                "--avatar-tier", "standard_lod0", str(traveler),
            ])
        self.assertEqual(code, 0)
        self.assertEqual(json.loads(out.getvalue())["files"][0]["avatar_budget"]["status"], "pass")

        out, log = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(log):
            code_yura_default = tool.main(["--check", "--budget-report", str(yura)])
        self.assertEqual(code_yura_default, 0)
        self.assertEqual(json.loads(out.getvalue())["files"][0]["avatar_budget"]["status"], "fail")

        out, log = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(log):
            code_yura_enforced = tool.main(["--enforce-avatar-budget", str(yura)])
        self.assertEqual(code_yura_enforced, 1)

    def test_find_binary_uses_win_which_and_ignores_cwd_shadow(self):
        self.assertIs(tool.resolve_non_cwd_binary, props.resolve_non_cwd_binary)
        fake_cwd = (self.root / "cwd").resolve()
        fake_bin = (self.root / "bin").resolve()
        fake_cwd.mkdir()
        fake_bin.mkdir()
        raw_path = os.pathsep.join([str(fake_cwd), str(fake_bin)])
        exe_name = "fake_gltfpack.cmd" if sys.platform == "win32" else "fake_gltfpack"
        cwd_exe = fake_cwd / exe_name
        bin_exe = fake_bin / exe_name
        for path, body in ((cwd_exe, "@echo bad\r\n" if sys.platform == "win32" else "#!/bin/sh\n"),
                           (bin_exe, "@echo good\r\n" if sys.platform == "win32" else "#!/bin/sh\n")):
            path.write_text(body, encoding="utf-8")
            if sys.platform != "win32":
                path.chmod(0o755)
        old_cwd = Path.cwd()
        os.chdir(fake_cwd)
        try:
            with patch("shutil.which", new=REAL_WHICH), patch.dict(os.environ, {"PATH": raw_path}):
                resolved = tool.find_binary("fake_gltfpack")
            self.assertIsNotNone(resolved)
            self.assertEqual(resolved.resolve(), bin_exe.resolve())
        finally:
            os.chdir(old_cwd)

    def test_load_enforces_max_bytes_strict_json_and_chunk_alignment(self):
        valid = glb()
        self.source.write_bytes(valid)
        with self.assertRaisesRegex(ValueError, "exceeds"):
            tool.load(self.source, max_bytes=32)

        # Duplicate JSON key rejected via split_glb/parse_json.
        dup_json = b'{"asset":{"version":"2.0"},"a":1,"a":2}'
        dup_json += b" " * (-len(dup_json) % 4)
        dup_glb = struct.pack("<4sIIII", b"glTF", 2, 20 + len(dup_json), len(dup_json), tool.GLB_JSON) + dup_json
        self.source.write_bytes(dup_glb)
        with self.assertRaisesRegex(ValueError, "repeats a key"):
            tool.load(self.source)

        # Non-4-byte-aligned trailing chunk rejected.
        bad_tail = valid[:8] + struct.pack("<I", len(valid) + 9) + valid[12:] + struct.pack("<II", 1, 0x54534554) + b"x"
        self.source.write_bytes(bad_tail)
        with self.assertRaisesRegex(ValueError, "multiple of 4"):
            tool.load(self.source)

    def test_values_checks_alignment_and_supports_sparse_and_implicit_zero(self):
        # Misaligned FLOAT accessor byteOffset=2 must fail.
        def misalign(doc):
            doc["accessors"][0]["byteOffset"] = 2
            doc["bufferViews"][0]["byteLength"] += 2
        self.assertEqual(self.run_cli("--check", edit=misalign), 2)
        self.assertIn("not aligned", self.log.getvalue())

        # Implicit-zero + sparse _SOFT_BELLY accessor works in inspect() and check().
        def make_sparse_soft(doc):
            part = doc["meshes"][0]["primitives"][0]
            soft_idx = part["attributes"]["_SOFT_BELLY"]
            acc = doc["accessors"][soft_idx]
            # Remove bufferView -> implicit zeros, then override vertex 1 to 0.75 via sparse.
            acc.pop("bufferView")
            idx_view = len(doc["bufferViews"])
            val_view = idx_view + 1
            # Append 4 bytes for sparse index (vertex 1) and 4 bytes for sparse value (0.75f).
            # We'll patch the BIN chunk via a raw build below.
            acc["sparse"] = {
                "count": 1,
                "indices": {"bufferView": idx_view, "componentType": 5121},
                "values": {"bufferView": val_view},
            }

        raw_base = glb()
        doc, blob = props.split_glb(raw_base)
        buf = bytearray(blob)
        make_sparse_soft(doc)
        idx_off = len(buf)
        buf.extend(struct.pack("<4B", 1, 0, 0, 0))
        val_off = len(buf)
        buf.extend(struct.pack("<f", 0.75))
        doc["bufferViews"].append({"buffer": 0, "byteOffset": idx_off, "byteLength": 1})
        doc["bufferViews"].append({"buffer": 0, "byteOffset": val_off, "byteLength": 4})
        doc["buffers"][0]["byteLength"] = len(buf)
        text = json.dumps(doc).encode()
        text += b" " * (-len(text) % 4)
        sparse_glb = (
            struct.pack("<4sIIII", b"glTF", 2, 28 + len(text) + len(buf), len(text), tool.GLB_JSON)
            + text + struct.pack("<II", len(buf), tool.GLB_BIN) + bytes(buf)
        )
        sparse_path = self.root / "sparse.vrm"
        sparse_path.write_bytes(sparse_glb)
        rep = tool.inspect(sparse_path)
        self.assertEqual(rep["faults"], [])
        s_doc, s_blob = tool.load(sparse_path)
        soft_idx = s_doc["meshes"][0]["primitives"][0]["attributes"]["_SOFT_BELLY"]
        self.assertEqual(list(tool.values(s_doc, s_blob, soft_idx, {tool.FLOAT: "f"}, 1)), [0.0, 0.75, 0.0, 0.0])

    def test_is_avatar_detects_vrm_in_extensions_dict_without_extensions_used(self):
        prop = self.root / "hidden_vrm.glb"
        prop.write_bytes(glb(edit=lambda d: d.update(extensionsUsed=[])))
        rep = tool.inspect(prop)
        self.assertTrue(rep["avatar_budget"]["applicable"])

    def test_optimize_runs_validate_props_and_writes_atomically(self):
        # Packed file with an invalid VRMC_springBone fails validate_props.check_file() in optimize().
        def bad_spring(doc):
            doc["extensionsUsed"].append("VRMC_springBone")
            doc["extensions"]["VRMC_springBone"] = {
                "specVersion": "1.0",
                "springs": [{"joints": [{"node": 0, "hitRadius": -2.0}]}],
            }
        self.assertEqual(self.pack(source=dict(edit=bad_spring), edit=bad_spring), 2)
        self.assertIn("invalid file", self.log.getvalue())
        self.assertFalse(self.output.exists())

        # Hard-link failure fails closed without falling back to a direct write, and cleans up temps.
        with patch("os.link", side_effect=OSError("no hardlink")), \
                patch.object(Path, "open", side_effect=AssertionError("must not fall back to direct open")):
            with self.assertRaisesRegex(OSError, "Atomic hard-link publish failed.*no hardlink"):
                tool._write_new_atomic(self.output, b"payload")
        self.assertFalse(self.output.exists())
        self.assertEqual([p.name for p in self.root.glob("*.tmp")], [])

        # FileExistsError from os.link raises ValueError and cleans up temps.
        with patch("os.link", side_effect=FileExistsError("exists")):
            with self.assertRaisesRegex(ValueError, "exists"):
                tool._write_new_atomic(self.output, b"payload")
        self.assertFalse(self.output.exists())
        self.assertEqual([p.name for p in self.root.glob("*.tmp")], [])

    def test_cli_disallows_abbreviated_flags(self):
        self.source.write_bytes(glb())
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as stop:
            tool.main(["--che", str(self.source)])
        self.assertEqual(stop.exception.code, 2)


if __name__ == "__main__":
    unittest.main()
