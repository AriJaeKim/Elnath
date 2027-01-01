"""Rebuild the MIT sheets in isolation and verify the actual player payload."""
from hashlib import sha256
import importlib.util
import json
from math import hypot
from pathlib import Path
import re
from shutil import copyfile
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

from PIL import Image

# Isolated Python omits the script directory from the module search path.
TOOLS = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("generate_textures", TOOLS / "generate_textures.py")
paint = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(paint)
AVATARS = paint.OUT.parent / "avatars"


def read_rig(rig):
    raw = (AVATARS / rig).read_bytes()
    size, = struct.unpack_from("<I", raw, 12)
    return json.loads(raw[20:20+size]), raw[28+size:]


class TravelerPaint(unittest.TestCase):
    def test_rebuild_matches_checked_in_pixels_and_embedded_maps(self):
        with TemporaryDirectory() as folder:
            out = Path(folder)
            paint.generate(out)
            for png in out.glob("*.png"):
                with self.subTest(name=png.name), Image.open(png) as a, Image.open(paint.OUT / png.name) as b:
                    self.assertEqual((a.size, a.mode), (b.size, b.mode))
                    self.assertTrue(a.tobytes() == b.tobytes(), png.name)

        for name in ("traveler.vrm", "traveler-layered.vrm"):
            with self.subTest(rig=name):
                self.check_rig(name)

    def test_traveler_rebuild_matches_files_and_documented_hashes(self):
        readme = (AVATARS / "README.md").read_text(encoding="utf-8")
        with TemporaryDirectory() as folder:
            # Mirror the generator's relative layout without touching the checkout.
            root = Path(folder)
            script = root / "tools/generate_traveler.py"
            script.parent.mkdir()
            copyfile(TOOLS / script.name, script)
            sheets = root / "assets/textures"
            sheets.mkdir(parents=True)
            for png in paint.OUT.glob("*.png"):
                copyfile(png, sheets / png.name)
            subprocess.run([sys.executable, "-I", "-B", str(script)], cwd=root, check=True)

            for name in ("traveler.vrm", "traveler-layered.vrm", "traveler.vrma"):
                with self.subTest(artifact=name):
                    digest = sha256((root / "assets/avatars" / name).read_bytes()).hexdigest()
                    self.assertEqual(digest, sha256((AVATARS / name).read_bytes()).hexdigest())
                    row = rf"^\| {re.escape(name)} \| [^|\n]+ \| `([0-9a-f]{{64}})` \|$"
                    self.assertEqual(re.findall(row, readme, re.MULTILINE), [digest])

    def test_finger_chains_and_skin(self):
        for name in ("traveler.vrm", "traveler-layered.vrm"):
            with self.subTest(rig=name):
                doc, binary = read_rig(name)
                skin = doc["skins"][0]
                roles = doc["extensions"]["VRMC_vrm"]["humanoid"]["humanBones"]

                def read(index, fmt):
                    accessor = doc["accessors"][index]
                    view = doc["bufferViews"][accessor["bufferView"]]
                    start = view["byteOffset"]
                    return struct.iter_unpack(fmt, binary[start:start+view["byteLength"]])

                binds = list(read(skin["inverseBindMatrices"], "<16f"))
                self.assertEqual(len(binds), len(skin["joints"]))
                weighted = set()
                elbows = [[roles[side+bone]["node"] for bone in ("UpperArm", "LowerArm")]
                          for side in ("left", "right")]
                for part in doc["meshes"][0]["primitives"]:
                    attrs = part["attributes"]
                    for joints, weights in zip(read(attrs["JOINTS_0"], "<4H"),
                                               read(attrs["WEIGHTS_0"], "<4f"), strict=True):
                        # Only the elbows blend, from the upper arm to the lower arm.
                        if weights != (1, 0, 0, 0):
                            blend = [skin["joints"][j] for j in joints[:2]]
                            self.assertIn(blend, elbows)
                            self.assertAlmostEqual(sum(weights), 1, places=5)
                            self.assertEqual(weights[2:], (0, 0))
                        weighted.add(skin["joints"][joints[0]])

                fingers = set()
                for side in ("left", "right"):
                    for digit in ("Index", "Middle", "Ring", "Little", "Thumb"):
                        links = ("Metacarpal", "Proximal") if digit == "Thumb" else ("Proximal", "Intermediate")
                        parent = roles[side+"Hand"]["node"]
                        for link in (*links, "Distal"):
                            role = side+digit+link
                            node = roles[role]["node"]
                            self.assertIn(node, doc["nodes"][parent]["children"])
                            self.assertIn(node, weighted, role)
                            fingers.add(node)
                            # Translation-only inverse binds must cancel the local offset.
                            base = binds[skin["joints"].index(parent)]
                            bind = binds[skin["joints"].index(node)]
                            for axis, offset in enumerate(doc["nodes"][node]["translation"]):
                                self.assertAlmostEqual(base[12+axis]-bind[12+axis], offset, places=6)
                            parent = node
                # Silk applies the glove sizing mask to these appended slots.
                self.assertEqual(fingers, set(skin["joints"][23:53]))
                self.assertEqual(len(fingers), 30)

    def check_rig(self, rig):
        doc, binary = read_rig(rig)
        images = doc["images"]
        for image in images:
            view = doc["bufferViews"][image["bufferView"]]
            start = view["byteOffset"]
            data = binary[start:start+view["byteLength"]]
            self.assertTrue(data == (paint.OUT / (image["name"] + ".png")).read_bytes(), image["name"])

        def texture(slot):
            return images[doc["textures"][slot["index"]]["source"]]["name"]

        materials = {m["name"]: m for m in doc["materials"]}
        face = next(p for p in doc["meshes"][0]["primitives"]
                    if doc["materials"][p["material"]]["name"] == "face")
        self.check_sculpt(doc, binary, face["attributes"])
        if rig == "traveler-layered.vrm":
            self.assertEqual({n.split(".")[0] for n in materials if "." in n},
                             {"jacket", "scarf", "headgear"})
            for name in ("scarf.rose", "headgear.rose"):
                self.assertEqual(texture(materials[name]["pbrMetallicRoughness"]["baseColorTexture"]), "cloth")
            materials["rose"] = materials["scarf.rose"]
        for name in ("hair", "lilac"):
            toon = materials[name]["extensions"]["VRMC_materials_mtoon"]
            self.assertEqual(texture(toon["shadingShiftTexture"]), "ring")
        for name, sheet in (("teal", "coat"), ("rose", "cloth"), ("iris", "iris"), ("face", "face")):
            self.assertEqual(texture(materials[name]["pbrMetallicRoughness"]["baseColorTexture"]), sheet)

    def check_sculpt(self, doc, binary, attrs):
        def vectors(name):
            accessor = doc["accessors"][attrs[name]]
            view = doc["bufferViews"][accessor["bufferView"]]
            start = view["byteOffset"]
            return struct.iter_unpack("<fff", binary[start:start+view["byteLength"]])

        # Measure the exported surface in millimetres, including portrait scaling.
        front = []
        for point, normal in zip(vectors("POSITION"), vectors("NORMAL"), strict=True):
            self.assertAlmostEqual(hypot(*normal), 1, places=5)
            x, y, z = (v*1000 for v in point)
            if z > 90:
                front.append((x, y, z, normal[1]))

        def sample(x, y):
            return min(front, key=lambda p: hypot(p[0]-x, p[1]-y))

        for side in (-1, 1):
            socket = sample(side*46, 1517)[2]
            self.assertGreater(sample(side*46, 1545)[2], socket+5)  # brow
            self.assertGreater(sample(side*46, 1485)[2], socket+5)  # cheek
        self.assertGreater(sample(0, 1486)[2], sample(0, 1476)[2]+10)
        self.assertLess(sample(0, 1481)[3], -.80)  # underside
        self.assertGreater(sample(0, 1494)[3], .30)  # bridge
        # Both lips turn back toward the camera around the painted smile.
        self.assertLess(sample(0, 1457)[3], -.50)
        self.assertGreater(sample(0, 1460)[3], -.35)
        self.assertGreater(sample(0, 1454)[3], -.45)
        # The groove below the lower lip rolls into the round chin.
        self.assertLess(sample(0, 1449)[3], -.55)
        self.assertGreater(sample(0, 1443)[3], -.10)
        self.assertLess(sample(0, 1433)[3], -.40)

    def test_painted_contrast(self):
        with Image.open(paint.OUT / "ring.png") as ring:
            self.assertEqual(ring.getextrema()[0], (0, 255))
            self.assertLess(ring.crop((0, 280, 512, 512)).getextrema()[0][1], 40)
        with Image.open(paint.OUT / "iris.png") as iris:
            self.assertGreater(iris.getpixel((201, 150))[1], iris.getpixel((201, 78))[1]+70)
            self.assertEqual(iris.getpixel((60, 55)), (255, 255, 255))
        with Image.open(paint.OUT / "face.png") as face:
            self.assertLess(face.getpixel((310, 341))[1], face.getpixel((256, 341))[1]-35)
        with Image.open(paint.OUT / "coat.png") as cloth:
            self.assertLess(cloth.getpixel((71, 20))[0], cloth.getpixel((81, 20))[0]-80)


if __name__ == "__main__":
    unittest.main()
