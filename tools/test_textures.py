"""Rebuild the MIT sheets in isolation and verify the actual player payload."""
import json
from math import hypot
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from PIL import Image
import generate_textures as paint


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

    def check_rig(self, rig):
        raw = (paint.OUT.parent / "avatars" / rig).read_bytes()
        size, = struct.unpack_from("<I", raw, 12)
        doc = json.loads(raw[20:20+size])
        binary = raw[28+size:]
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
