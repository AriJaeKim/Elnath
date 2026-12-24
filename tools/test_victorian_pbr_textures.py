"""Check the Victorian PBR sheets against their generator, using the standard library only."""

from contextlib import redirect_stderr, redirect_stdout
import importlib.util
from io import StringIO
from math import sqrt
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest
from unittest import mock
import zlib


# Isolated Python omits the script directory from the module search path.
TOOLS = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location(
    "generate_victorian_pbr_textures", TOOLS / "generate_victorian_pbr_textures.py")
sheets = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(sheets)

N = sheets.N
STRIDE = 3 * N
SEAM_RATIO = 1.5  # Wrap step against the steps on either side of it.
MIN_ROUGHNESS = 0.089  # Bevy clamps perceptual roughness here.


def decode(data):
    """Decode the RGB8 PNG subset through the system zlib. Returns (chunk names, pixels)."""
    assert data[:8] == b"\x89PNG\r\n\x1a\n"
    at, names, body = 8, [], b""
    while at < len(data):
        size, = struct.unpack_from(">I", data, at)
        kind, chunk = data[at + 4:at + 8], data[at + 8:at + 8 + size]
        crc, = struct.unpack_from(">I", data, at + 8 + size)
        assert crc == zlib.crc32(kind + chunk), kind
        names.append(kind.decode())
        if kind == b"IHDR":
            assert struct.unpack(">IIBBBBB", chunk) == (N, N, 8, 2, 0, 0, 0)
        elif kind == b"IDAT":
            body += chunk
        at += 12 + size
    raw = zlib.decompress(body)
    assert len(raw) == N * (STRIDE + 1)
    rows, above = [], bytes(STRIDE)
    for y in range(N):
        kind, *line = raw[y * (STRIDE + 1):(y + 1) * (STRIDE + 1)]
        for x in range(STRIDE):
            left = line[x - 3] if x >= 3 else 0
            guess = (0, left, above[x], (left + above[x]) // 2)[kind]
            line[x] = (line[x] + guess) & 255
        above = line
        rows.append(bytes(line))
    return names, b"".join(rows)


def seam_ratios(pixels):
    """Compare the wrap step with its neighbours, for rows and then columns."""
    def step(a, b):
        return sum(abs(p - q) for p, q in zip(a, b)) / len(a)

    def row(y):
        return pixels[y % N * STRIDE:y % N * STRIDE + STRIDE]

    def column(x):
        return b"".join(pixels[3 * (x % N) + c::STRIDE] for c in range(3))

    return [step(line(-1), line(0)) / (max(step(line(-2), line(-1)), step(line(0), line(1))) + 0.5)
            for line in (row, column)]


def mean(values):
    return sum(values) / len(values)


def deviation(values):
    centre = mean(values)
    return sqrt(sum((v - centre) ** 2 for v in values) / len(values))


def correlation(a, b):
    x, y = mean(a), mean(b)
    return (sum((p - x) * (q - y) for p, q in zip(a, b)) / len(a)
            / (deviation(a) * deviation(b) + 1e-9))


def quantile(values, q):
    return sorted(values)[int(q * (len(values) - 1))]


class Material:
    """Shared checks. Each subclass covers one material, so they can run in parallel."""

    name = None
    luma = None  # Allowed mean sRGB luminance, 0 to 255.
    chroma = 45  # Allowed mean spread between the largest and smallest channel.
    glossy = None  # The smoothest tenth of the surface stays below this roughness.

    @classmethod
    def setUpClass(cls):
        cls.files = {kind: (sheets.OUT / f"{cls.name}_{kind}.png").read_bytes()
                     for kind in sheets.MAPS}
        cls.maps, cls.chunks = {}, {}
        for kind, data in cls.files.items():
            cls.chunks[kind], cls.maps[kind] = decode(data)

    def test_check_mode_matches_committed_bytes(self):
        out, err = StringIO(), StringIO()
        argv = ["generate", "--check", self.name]
        with mock.patch("sys.argv", argv), redirect_stdout(out), redirect_stderr(err):
            status = sheets.main()
        self.assertEqual((status, err.getvalue()), (0, ""))
        self.assertIn("3 sheets checked, 0 problems", out.getvalue())

    def test_only_albedo_is_tagged_srgb(self):
        for kind, names in self.chunks.items():
            with self.subTest(map=kind):
                self.assertEqual("sRGB" in names, kind == "albedo")

    def test_edges_continue_across_the_wrap(self):
        for kind, pixels in self.maps.items():
            with self.subTest(map=kind):
                for ratio in seam_ratios(pixels):
                    self.assertLess(ratio, SEAM_RATIO)

    def test_normals_are_unit_length_and_face_out(self):
        pixels = self.maps["normal"]
        axes = [[(v - 128) / 127 for v in pixels[c::3]] for c in range(3)]
        lengths = [x * x + y * y + z * z for x, y, z in zip(*axes)]
        self.assertGreater(min(lengths), 0.98 ** 2)
        self.assertLess(max(lengths), 1.02 ** 2)
        self.assertGreater(min(axes[2]), 0.3)
        for axis in axes[:2]:
            # Relief varies but does not lean, since a tile starts and ends level.
            self.assertGreater(deviation(axis), 0.05)
            self.assertLess(abs(mean(axis)), 0.05)

    def test_orm_channels_are_packed_for_bevy(self):
        occlusion, roughness, metallic = ([v / 255 for v in self.maps["orm"][c::3]]
                                          for c in range(3))
        self.assertGreater(min(occlusion), 0.15)
        self.assertGreater(quantile(occlusion, 0.9), 0.95)
        self.assertGreater(deviation(occlusion), 0.05)
        self.assertGreater(min(roughness), MIN_ROUGHNESS)
        self.assertGreater(deviation(roughness), 0.04)
        self.assertLess(quantile(roughness, 0.1), self.glossy)
        self.assertGreater(quantile(roughness, 0.995), 0.8)
        self.assertEqual(max(metallic), 0)
        # Recesses are both darker and rougher, which fails if the channels are swapped.
        self.assertLess(correlation(occlusion, roughness), -0.15)

    def test_albedo_is_muted_and_unlit(self):
        red, green, blue = (self.maps["albedo"][c::3] for c in range(3))
        luma = [0.2126 * r + 0.7152 * g + 0.0722 * b for r, g, b in zip(red, green, blue)]
        spread = [max(texel) - min(texel) for texel in zip(red, green, blue)]
        self.assertGreater(mean(luma), self.luma[0])
        self.assertLess(mean(luma), self.luma[1])
        self.assertGreater(deviation(luma), 4)
        self.assertGreater(min(luma), 10)
        self.assertLess(max(luma), 190)
        self.assertLess(mean(spread), self.chroma)
        self.assertLess(max(spread), 80)
        # Baked light would tie brightness to the way the surface faces.
        for c in range(2):
            self.assertLess(abs(correlation(luma, self.maps["normal"][c::3])), 0.15)


class Cobble(Material, unittest.TestCase):
    name, luma, chroma, glossy = "cobble", (50, 85), 18, 0.45

    def test_stone_tops_are_smoother_than_grout(self):
        occlusion, roughness = self.maps["orm"][0::3], self.maps["orm"][1::3]
        tops = [r / 255 for o, r in zip(occlusion, roughness) if o > 250]
        grout = [r / 255 for o, r in zip(occlusion, roughness) if o < 150]
        self.assertLess(mean(tops), 0.5)
        self.assertGreater(mean(grout), 0.85)


class Brick(Material, unittest.TestCase):
    name, luma, chroma, glossy = "brick", (60, 95), 40, 0.8


class Plaster(Material, unittest.TestCase):
    name, luma, chroma, glossy = "plaster", (115, 150), 15, 0.8


class Timber(Material, unittest.TestCase):
    name, luma, chroma, glossy = "timber", (38, 70), 40, 0.55


class Slate(Material, unittest.TestCase):
    name, luma, chroma, glossy = "slate", (60, 100), 25, 0.6


class Generator(unittest.TestCase):
    def test_every_material_has_a_check_and_three_files(self):
        self.assertEqual({c.name for c in Material.__subclasses__()}, set(sheets.MATERIALS))
        expected = {f"{m}_{k}.png" for m in sheets.MATERIALS for k in sheets.MAPS}
        self.assertEqual({path.name for path in sheets.OUT.iterdir()}, expected)

    def test_normals_use_opengl_axes(self):
        flat = [[0.0] * N for _ in range(N)]
        self.assertEqual(set(zip(*[iter(sheets.normal_map(flat))] * 3)), {(128, 128, 255)})
        flat[100][200] = 1.0
        bump = sheets.normal_map(flat)

        def texel(x, y):
            return bump[y * STRIDE + 3 * x:y * STRIDE + 3 * x + 3]

        self.assertGreater(texel(201, 100)[0], 128)  # Right of the bump faces +X.
        self.assertLess(texel(199, 100)[0], 128)
        self.assertGreater(texel(200, 99)[1], 128)  # Above the bump in the image faces +Y.
        self.assertLess(texel(200, 101)[1], 128)

    def test_seam_check_rejects_a_sheet_that_does_not_tile(self):
        # Repeat half of a sheet to break one axis at a time.
        _, pixels = decode((sheets.OUT / "cobble_normal.png").read_bytes())
        rows = [pixels[y * STRIDE:(y + 1) * STRIDE] for y in range(N)]
        half = N // 2
        tall = b"".join(rows[:half] * 2)
        wide = b"".join(row[:3 * half] * 2 for row in rows)
        self.assertGreater(seam_ratios(tall)[0], SEAM_RATIO)
        self.assertGreater(seam_ratios(wide)[1], SEAM_RATIO)

    def test_drift_missing_and_extra_files_are_reported(self):
        with TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "cobble_albedo.png").write_bytes(b"old")
            (root / "extra.png").write_bytes(b"")
            errors = sheets.stale({"cobble_albedo.png": b"new", "cobble_orm.png": b""}, root)
        self.assertEqual(errors, ["cobble_albedo.png: differs from the generator",
                                  "cobble_orm.png: missing", "extra.png: not generated"])

    def test_deflate_survives_skewed_and_constant_input(self):
        # Fibonacci counts force codes past the 15-bit limit before rescaling.
        skewed, a, b = bytearray(), 1, 1
        for symbol in range(24):
            skewed += bytes([symbol]) * a
            a, b = b, a + b
        for data in (bytes(skewed), bytes(5000), bytes(range(256)) * 9, b"x"):
            packed = sheets.deflate(data, 1 << 20)
            self.assertEqual(zlib.decompress(packed, -15), data)


if __name__ == "__main__":
    unittest.main()
