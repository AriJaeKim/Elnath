"""Check the Victorian PBR sheets against their generator, using the standard library only."""

from contextlib import redirect_stderr, redirect_stdout
import importlib.util
from io import StringIO
from math import sqrt
import os
from pathlib import Path
from shutil import copyfile
import struct
import sys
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

    def test_partial_check_compares_selected_sheets_and_full_check_detects_orphans(self):
        with TemporaryDirectory() as folder:
            root = Path(folder)
            for mat in ("cobble", "brick"):
                for kind in sheets.MAPS:
                    copyfile(sheets.OUT / f"{mat}_{kind}.png", root / f"{mat}_{kind}.png")
            (root / "wrought_iron_brass_albedo.png").write_bytes(b"optional-trim")
            (root / "notes.png").write_bytes(b"unrelated")

            # Explicit material selection checks only the named sheets.
            for selected, expected_count in ((["cobble"], 3), (["cobble", "brick"], 6)):
                out, err = StringIO(), StringIO()
                argv = ["generate", "--check", *selected, "--out", str(root)]
                with mock.patch("sys.argv", argv), redirect_stdout(out), redirect_stderr(err):
                    status = sheets.main()
                self.assertEqual((status, err.getvalue()), (0, ""))
                self.assertIn(f"{expected_count} sheets checked, 0 problems", out.getvalue())

            # Drift in a selected sheet is still caught under partial --check.
            (root / "cobble_albedo.png").write_bytes(b"tampered")
            out_bad, err_bad = StringIO(), StringIO()
            argv_bad = ["generate", "--check", "cobble", "--out", str(root)]
            with mock.patch("sys.argv", argv_bad), redirect_stdout(out_bad), redirect_stderr(err_bad):
                status_bad = sheets.main()
            self.assertEqual(status_bad, 1)
            self.assertIn("cobble_albedo.png: differs from the generator", err_bad.getvalue())

            # Full default --check still reports unrequested orphans.
            for src in sheets.OUT.glob("*.png"):
                copyfile(src, root / src.name)
            out_full, err_full = StringIO(), StringIO()
            argv_full = ["generate", "--check", "--out", str(root)]
            with mock.patch("sys.argv", argv_full), redirect_stdout(out_full), redirect_stderr(err_full):
                status_full = sheets.main()
            self.assertEqual(status_full, 1)
            self.assertIn("notes.png: not generated", err_full.getvalue())
            self.assertIn("wrought_iron_brass_albedo.png: not generated", err_full.getvalue())

            # Explicit --check cobble against that mixed directory still succeeds cleanly.
            out_part, err_part = StringIO(), StringIO()
            argv_part = ["generate", "--check", "cobble", "--out", str(root)]
            with mock.patch("sys.argv", argv_part), redirect_stdout(out_part), redirect_stderr(err_part):
                status_part = sheets.main()
            self.assertEqual((status_part, err_part.getvalue()), (0, ""))

    def test_atomic_write_replaces_via_temp_and_cleans_up_on_error(self):
        with TemporaryDirectory() as folder:
            root = Path(folder)
            calls = []
            real_replace = os.replace

            def record_replace(src, dst):
                src_path, dst_path = Path(src), Path(dst)
                self.assertEqual(src_path.parent, root)
                self.assertEqual(dst_path.parent, root)
                self.assertTrue(src_path.name.endswith(".tmp"))
                calls.append((src_path.name, dst_path.name))
                return real_replace(src, dst)

            out, err = StringIO(), StringIO()
            argv = ["generate", "cobble", "--out", str(root)]
            with (
                mock.patch("sys.argv", argv),
                mock.patch.object(sheets.os, "replace", side_effect=record_replace),
                redirect_stdout(out),
                redirect_stderr(err),
            ):
                status = sheets.main()
            self.assertEqual((status, err.getvalue()), (0, ""))
            self.assertEqual(len(calls), 3)
            self.assertEqual([p.name for p in root.glob("*.tmp")], [])

            target = root / "cobble_albedo.png"
            target.write_bytes(b"previous")
            with (
                mock.patch.object(sheets.os, "replace", side_effect=PermissionError("locked")),
                self.assertRaises(PermissionError),
            ):
                sheets.write_png_atomic(target, b"replacement")
            self.assertEqual(target.read_bytes(), b"previous")
            self.assertEqual([p.name for p in root.glob("*.tmp")], [])

            with (
                mock.patch.object(Path, "is_symlink", return_value=True),
                self.assertRaises(OSError),
            ):
                sheets.write_png_atomic(target, b"replacement")

    def test_deflate_survives_skewed_and_constant_input(self):
        # Fibonacci counts force codes past the 15-bit limit before rescaling.
        skewed, a, b = bytearray(), 1, 1
        for symbol in range(24):
            skewed += bytes([symbol]) * a
            a, b = b, a + b
        for data in (bytes(skewed), bytes(5000), bytes(range(256)) * 9, b"x"):
            packed = sheets.deflate(data, 1 << 20)
            self.assertEqual(zlib.decompress(packed, -15), data)

    def test_no_pillow_dependency_is_loaded(self):
        # Other texture tests import Pillow during discovery. Exercise this
        # generator from a fresh import with Pillow unavailable throughout.
        with mock.patch.dict(sys.modules, {"PIL": None, "PIL.Image": None}):
            generator = importlib.util.module_from_spec(_spec)
            _spec.loader.exec_module(generator)
            pixels = generator.render("brick")["albedo"]
            _, decoded = decode(generator.png(pixels, srgb=True))
            self.assertEqual(decoded, pixels)


def _assert_normals_unit_and_outward(case, pixels):
    axes = [[(v - 128) / 127 for v in pixels[c::3]] for c in range(3)]
    lengths = [x * x + y * y + z * z for x, y, z in zip(*axes)]
    case.assertGreater(min(lengths), 0.98 ** 2)
    case.assertLess(max(lengths), 1.02 ** 2)
    case.assertGreater(min(axes[2]), 0.3)
    for axis in axes[:2]:
        case.assertGreater(deviation(axis), 0.05)
        case.assertLess(abs(mean(axis)), 0.05)


def _assert_orm_valid_bytes_and_ranges(case, pixels, *, glossy, metallic):
    case.assertEqual(len(pixels), 3 * N * N)
    case.assertGreaterEqual(min(pixels), 0)
    case.assertLessEqual(max(pixels), 255)
    occlusion, roughness, metal = ([v / 255 for v in pixels[c::3]] for c in range(3))
    case.assertGreater(min(occlusion), 0.15)
    case.assertGreater(quantile(occlusion, 0.9), 0.95)
    case.assertGreater(deviation(occlusion), 0.05)
    case.assertGreater(min(roughness), MIN_ROUGHNESS)
    case.assertGreater(deviation(roughness), 0.04)
    case.assertLess(quantile(roughness, 0.1), glossy)
    case.assertGreater(quantile(roughness, 0.995), 0.8)
    case.assertLess(correlation(occlusion, roughness), -0.15)
    if metallic:
        case.assertLess(min(metal), 0.35)
        case.assertGreater(max(metal), 0.85)
        case.assertGreater(quantile(metal, 0.9), 0.85)
        case.assertGreater(deviation(metal), 0.10)
    else:
        case.assertEqual(max(metal), 0)


class WroughtIronBrass(unittest.TestCase):
    """Checks for the procedural wrought-iron and antique-brass trim PBR sheet."""

    @classmethod
    def setUpClass(cls):
        cls.files = sheets.build("wrought_iron_brass")
        cls.maps, cls.chunks = {}, {}
        for kind in sheets.MAPS:
            cls.chunks[kind], cls.maps[kind] = decode(cls.files[f"wrought_iron_brass_{kind}.png"])

    def test_only_albedo_is_tagged_srgb(self):
        for kind, names in self.chunks.items():
            with self.subTest(map=kind):
                self.assertEqual("sRGB" in names, kind == "albedo")

    def test_edges_continue_across_top_bottom_and_left_right_wrap(self):
        for kind, pixels in self.maps.items():
            with self.subTest(map=kind):
                vertical, horizontal = seam_ratios(pixels)
                self.assertLess(vertical, SEAM_RATIO)
                self.assertLess(horizontal, SEAM_RATIO)

    def test_normals_are_unit_length_and_face_out(self):
        _assert_normals_unit_and_outward(self, self.maps["normal"])

    def test_orm_channels_are_packed_with_valid_metallic_trim_ranges(self):
        _assert_orm_valid_bytes_and_ranges(self, self.maps["orm"], glossy=0.35, metallic=True)

    def test_albedo_is_muted_and_unlit(self):
        red, green, blue = (self.maps["albedo"][c::3] for c in range(3))
        luma = [0.2126 * r + 0.7152 * g + 0.0722 * b for r, g, b in zip(red, green, blue)]
        spread = [max(texel) - min(texel) for texel in zip(red, green, blue)]
        self.assertGreater(mean(luma), 55)
        self.assertLess(mean(luma), 115)
        self.assertGreater(deviation(luma), 12)
        self.assertGreater(min(luma), 15)
        self.assertLess(max(luma), 190)
        self.assertLess(mean(spread), 35)
        self.assertLess(max(spread), 80)
        for c in range(2):
            self.assertLess(abs(correlation(luma, self.maps["normal"][c::3])), 0.15)

    def test_byte_for_byte_determinism_and_seed_variation(self):
        # Default seed reproduces identical PNG bytes without Pillow.
        repeat = sheets.build("wrought_iron_brass")
        self.assertEqual(repeat, self.files)

        # Explicit non-zero seed is deterministic and produces a distinct valid sheet.
        seeded_a = sheets.render("wrought_iron_brass", seed=42)
        seeded_b = sheets.render("wrought_iron_brass", seed=42)
        self.assertEqual(seeded_a, seeded_b)
        self.assertNotEqual(seeded_a["albedo"], self.maps["albedo"])
        for kind, pixels in seeded_a.items():
            for ratio in seam_ratios(pixels):
                self.assertLess(ratio, SEAM_RATIO)
        _assert_normals_unit_and_outward(self, seeded_a["normal"])
        _assert_orm_valid_bytes_and_ranges(self, seeded_a["orm"], glossy=0.35, metallic=True)

    def test_cli_write_and_check_round_trip(self):
        with TemporaryDirectory() as folder:
            out_dir = Path(folder)
            out, err = StringIO(), StringIO()
            argv = ["generate", "wrought_iron_brass", "--out", str(out_dir)]
            with mock.patch("sys.argv", argv), redirect_stdout(out), redirect_stderr(err):
                status = sheets.main()
            self.assertEqual((status, err.getvalue()), (0, ""))
            for filename, expected in self.files.items():
                self.assertEqual((out_dir / filename).read_bytes(), expected)

            out_chk, err_chk = StringIO(), StringIO()
            argv_chk = ["generate", "--check", "wrought_iron_brass", "--out", str(out_dir)]
            with mock.patch("sys.argv", argv_chk), redirect_stdout(out_chk), redirect_stderr(err_chk):
                status_chk = sheets.main()
            self.assertEqual((status_chk, err_chk.getvalue()), (0, ""))
            self.assertIn("3 sheets checked, 0 problems", out_chk.getvalue())

            for kind in sheets.MAPS:
                copyfile(sheets.OUT / f"cobble_{kind}.png", out_dir / f"cobble_{kind}.png")
            out_mix, err_mix = StringIO(), StringIO()
            argv_mix = ["generate", "--check", "wrought_iron_brass", "--out", str(out_dir)]
            with mock.patch("sys.argv", argv_mix), redirect_stdout(out_mix), redirect_stderr(err_mix):
                status_mix = sheets.main()
            self.assertEqual((status_mix, err_mix.getvalue()), (0, ""))
            self.assertIn("3 sheets checked, 0 problems", out_mix.getvalue())


class SilverPalaceDetail(unittest.TestCase):
    """Checks for --silver-palace-detail mortar micro-puddles and weathered stone normals."""

    @classmethod
    def setUpClass(cls):
        cls.cobble_files = sheets.build("cobble", silver_palace_detail=True)
        cls.cobble_chunks, cls.cobble_maps = {}, {}
        for kind in sheets.MAPS:
            cls.cobble_chunks[kind], cls.cobble_maps[kind] = decode(
                cls.cobble_files[f"cobble_{kind}.png"])
        cls.brick_maps = sheets.render("brick", silver_palace_detail=True)
        cls.plaster_maps = sheets.render("plaster", silver_palace_detail=True)

    def test_detail_sheets_wrap_seamlessly_and_preserve_normal_and_orm_invariants(self):
        cases = (
            ("cobble", self.cobble_maps, 0.45),
            ("brick", self.brick_maps, 0.80),
            ("plaster", self.plaster_maps, 0.80),
        )
        for name, maps, glossy in cases:
            with self.subTest(material=name):
                for kind, pixels in maps.items():
                    vertical, horizontal = seam_ratios(pixels)
                    self.assertLess(vertical, SEAM_RATIO)
                    self.assertLess(horizontal, SEAM_RATIO)
                _assert_normals_unit_and_outward(self, maps["normal"])
                _assert_orm_valid_bytes_and_ranges(self, maps["orm"], glossy=glossy, metallic=False)
        for kind, names in self.cobble_chunks.items():
            self.assertEqual("sRGB" in names, kind == "albedo")

    def test_weathered_stone_detail_adds_toroidal_micro_relief_and_supports_zero_strength(self):
        flat = [2.0] * (N * N)
        unchanged, _ = sheets.weathered_stone_detail(flat, seed=0, strength=0.0)
        self.assertEqual(unchanged, flat)

        weathered, fissures = sheets.weathered_stone_detail(
            flat, seed=7, strength=1.0, surface_mask=[1.0] * (N * N))
        self.assertGreater(max(fissures), 0.4)
        self.assertGreaterEqual(min(fissures), 0.0)
        self.assertLessEqual(max(fissures), 1.0)
        rows = [weathered[i:i + N] for i in range(0, N * N, N)]
        normals = sheets.normal_map(rows)
        for ratio in seam_ratios(normals):
            self.assertLess(ratio, SEAM_RATIO)
        _assert_normals_unit_and_outward(self, normals)

    def test_mortar_micro_puddles_create_wet_pockets_and_higher_crevice_contrast(self):
        height, color, gloss, direct = sheets.cobble()
        h_out, c_out, g_out, d_out, puddles = sheets.mortar_micro_puddle_detail(
            height, color, gloss, seed=0, contrast=1.0, direct=direct)
        wet_indices = [i for i, p in enumerate(puddles) if p > 0.35]
        dry_mortar_indices = [i for i, p in enumerate(puddles) if p < 0.05 and gloss[i] > 0.88]
        self.assertGreater(len(wet_indices), 100)
        self.assertLess(len(wet_indices), int(0.25 * N * N))
        self.assertGreater(len(dry_mortar_indices), 1000)

        # Micro-puddle pockets become smoother than dry mortar while staying above Bevy's floor.
        wet_rough = mean([g_out[i] for i in wet_indices])
        dry_rough = mean([g_out[i] for i in dry_mortar_indices])
        self.assertLess(wet_rough, 0.55)
        self.assertGreater(dry_rough, 0.88)
        self.assertGreater(min(g_out), MIN_ROUGHNESS)
        # Dry mortar cavities gain stronger occlusion contrast.
        self.assertLess(mean([d_out[i] for i in dry_mortar_indices]), 0.92)
        self.assertNotEqual(h_out, height)
        self.assertNotEqual(c_out, color)

    def test_silver_palace_detail_is_byte_deterministic_and_cli_round_trips(self):
        # Detail output differs from default committed cobble sheets.
        committed_normal = (sheets.OUT / "cobble_normal.png").read_bytes()
        self.assertNotEqual(self.cobble_files["cobble_normal.png"], committed_normal)

        with TemporaryDirectory() as folder:
            out_dir = Path(folder)
            out, err = StringIO(), StringIO()
            argv = ["generate", "--silver-palace-detail", "cobble", "--out", str(out_dir)]
            with mock.patch("sys.argv", argv), redirect_stdout(out), redirect_stderr(err):
                status = sheets.main()
            self.assertEqual((status, err.getvalue()), (0, ""))
            for filename, expected in self.cobble_files.items():
                self.assertEqual((out_dir / filename).read_bytes(), expected)

            out_chk, err_chk = StringIO(), StringIO()
            argv_chk = ["generate", "--check", "--silver-palace-detail", "cobble",
                        "--out", str(out_dir)]
            with mock.patch("sys.argv", argv_chk), redirect_stdout(out_chk), redirect_stderr(err_chk):
                status_chk = sheets.main()
            self.assertEqual((status_chk, err_chk.getvalue()), (0, ""))
            self.assertIn("3 sheets checked, 0 problems", out_chk.getvalue())


if __name__ == "__main__":
    unittest.main()
