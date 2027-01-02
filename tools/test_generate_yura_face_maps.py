"""Standard-library unit tests for tools/generate_yura_face_maps.py."""

from __future__ import annotations

from contextlib import redirect_stderr, redirect_stdout
import importlib.util
from io import StringIO
from math import cos, hypot, sin, radians
from pathlib import Path
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
import zlib


# Isolated Python (`python -I`) omits the script directory from sys.path.
TOOLS = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location(
    "generate_yura_face_maps", TOOLS / "generate_yura_face_maps.py"
)
gen = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(gen)

TEST_SIZE_PX = 128


def decode_png(data: bytes) -> tuple[int, int, int, list[str], bytes]:
    """Decode an 8-bit RGB/RGBA PNG and verify header, CRCs, and scanlines."""
    assert data[:8] == b"\x89PNG\r\n\x1a\n", "invalid PNG signature"
    offset = 8
    chunk_names: list[str] = []
    idat_parts: list[bytes] = []
    width = height = color_type = 0

    while offset < len(data):
        length, = struct.unpack_from(">I", data, offset)
        kind = data[offset + 4 : offset + 8]
        payload = data[offset + 8 : offset + 8 + length]
        crc_stored, = struct.unpack_from(">I", data, offset + 8 + length)
        crc_computed = zlib.crc32(payload, zlib.crc32(kind)) & 0xFFFFFFFF
        assert crc_stored == crc_computed, f"CRC mismatch in chunk {kind!r}"
        name = kind.decode("ascii")
        chunk_names.append(name)
        if kind == b"IHDR":
            width, height, bit_depth, color_type, comp, filt, interlace = struct.unpack(
                ">IIBBBBB", payload
            )
            assert (bit_depth, comp, filt, interlace) == (8, 0, 0, 0)
            assert color_type in (2, 6)
        elif kind == b"IDAT":
            idat_parts.append(payload)
        elif kind == b"IEND":
            assert length == 0
        offset += 12 + length

    assert offset == len(data), "trailing bytes after IEND"
    assert chunk_names[0] == "IHDR" and chunk_names[-1] == "IEND"
    channels = 4 if color_type == 6 else 3
    stride = width * channels
    raw = zlib.decompress(b"".join(idat_parts))
    assert len(raw) == height * (stride + 1)

    pixels = bytearray(height * stride)
    prev_row = bytearray(stride)
    for y in range(height):
        row_offset = y * (stride + 1)
        filter_type = raw[row_offset]
        line = bytearray(raw[row_offset + 1 : row_offset + 1 + stride])
        if filter_type == 0:
            pass
        elif filter_type == 1:
            for i in range(channels, stride):
                line[i] = (line[i] + line[i - channels]) & 0xFF
        elif filter_type == 2:
            for i in range(stride):
                line[i] = (line[i] + prev_row[i]) & 0xFF
        elif filter_type == 3:
            for i in range(stride):
                left = line[i - channels] if i >= channels else 0
                line[i] = (line[i] + ((left + prev_row[i]) >> 1)) & 0xFF
        else:
            raise AssertionError(f"unexpected PNG filter type {filter_type}")
        pixels[y * stride : (y + 1) * stride] = line
        prev_row = line
    return width, height, channels, chunk_names, bytes(pixels)


def sample_bilinear(
    pixels: bytes, size: int, channels: int, u: float, v: float
) -> tuple[float, ...]:
    """Bilinear sample in [0, 1] matching GPU textureSample on [0, 1]^2."""
    fx = gen.clamp(u) * size - 0.5
    fy = gen.clamp(v) * size - 0.5
    x0 = max(0, min(size - 1, int(fx) if fx >= 0.0 else 0))
    y0 = max(0, min(size - 1, int(fy) if fy >= 0.0 else 0))
    x1 = min(size - 1, x0 + 1)
    y1 = min(size - 1, y0 + 1)
    tx = gen.clamp(fx - x0)
    ty = gen.clamp(fy - y0)

    def at(px: int, py: int) -> tuple[int, ...]:
        base = (py * size + px) * channels
        return tuple(pixels[base : base + channels])

    p00, p10 = at(x0, y0), at(x1, y0)
    p01, p11 = at(x0, y1), at(x1, y1)
    out = []
    for c in range(channels):
        top = p00[c] + (p10[c] - p00[c]) * tx
        bot = p01[c] + (p11[c] - p01[c]) * tx
        out.append((top + (bot - top) * ty) / 255.0)
    return tuple(out)


def silk_face_sdf_d(
    pixels: bytes, size: int, u: float, v: float, yaw_deg: float
) -> float:
    """Mirror `silk.wesl::face_light()` (`custom != 0u`) signed threshold `d`."""
    # GPU Rgba8UnormSrgb decodes each texel sRGB -> linear before bilinear filtering.
    fx = gen.clamp(u) * size - 0.5
    fy = gen.clamp(v) * size - 0.5
    x0 = max(0, min(size - 1, int(fx) if fx >= 0.0 else 0))
    y0 = max(0, min(size - 1, int(fy) if fy >= 0.0 else 0))
    x1 = min(size - 1, x0 + 1)
    y1 = min(size - 1, y0 + 1)
    tx = gen.clamp(fx - x0)
    ty = gen.clamp(fy - y0)

    def at_lin(px: int, py: int, ch: int) -> float:
        return gen.srgb_u8_to_linear(pixels[(py * size + px) * 4 + ch])

    def bilerp(ch: int) -> float:
        top = at_lin(x0, y0, ch) + (at_lin(x1, y0, ch) - at_lin(x0, y0, ch)) * tx
        bot = at_lin(x0, y1, ch) + (at_lin(x1, y1, ch) - at_lin(x0, y1, ch)) * tx
        return top + (bot - top) * ty

    mask_r = bilerp(0)
    mask_g = bilerp(1)
    light_x = sin(radians(yaw_deg))
    light_z = cos(radians(yaw_deg))
    field = mask_r + (mask_g - mask_r) * gen.smoothstep(-0.06, 0.06, light_x)
    horizontal = hypot(light_x, light_z)
    facing = light_z / max(horizontal, 0.001)
    return field - 0.47 + facing * (0.05 if facing > 0.0 else 0.64)


def silk_recessed_uv(
    pixels: bytes,
    size: int,
    uv: tuple[float, float],
    view_uv: tuple[float, float],
    facing: float,
) -> tuple[float, float]:
    """Mirror `silk.wesl::recessed_uv()` against the linear HDMF iris map."""
    depth_scale = 0.16
    max_offset = 0.5
    boost = 1.0 + (1.0 / (facing * facing + 0.25) ** 0.5 - 1.0) * 0.6
    rx = -view_uv[0] * depth_scale * boost
    ry = -view_uv[1] * depth_scale * boost
    denom = (1.0 + (rx * rx + ry * ry) / (max_offset * max_offset)) ** 0.5
    bx, by = rx / denom, ry / denom

    g0 = sample_bilinear(pixels, size, 3, uv[0], uv[1])[1]
    depth = 1.0 - g0
    protect = gen.smoothstep(0.0, 0.20, depth)
    px, py = bx * protect, by * protect

    mid_u = gen.clamp(uv[0] + 0.5 * px)
    mid_v = gen.clamp(uv[1] + 0.5 * py)
    end_u = gen.clamp(uv[0] + px)
    end_v = gen.clamp(uv[1] + py)
    middle = 0.5 - sample_bilinear(pixels, size, 3, mid_u, mid_v)[1]
    last = -sample_bilinear(pixels, size, 3, end_u, end_v)[1]
    second = middle > 0.0
    before = middle if second else depth
    after = last if second else middle
    fraction = before / max(before - after, 1e-6)
    hit = (0.5 if second else 0.0) + 0.5 * fraction
    return (gen.clamp(uv[0] + hit * px), gen.clamp(uv[1] + hit * py))


class TestYuraFaceMaps(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.maps = gen.build_maps(TEST_SIZE_PX)
        cls.face_png = cls.maps[gen.FACE_SDF_FILENAME]
        cls.iris_png = cls.maps[gen.IRIS_HDMF_FILENAME]
        (
            cls.face_w,
            cls.face_h,
            cls.face_c,
            cls.face_chunks,
            cls.face_pixels,
        ) = decode_png(cls.face_png)
        (
            cls.iris_w,
            cls.iris_h,
            cls.iris_c,
            cls.iris_chunks,
            cls.iris_pixels,
        ) = decode_png(cls.iris_png)

    def face_pixel(self, x: int, y: int) -> tuple[int, int, int, int]:
        base = (y * self.face_w + x) * 4
        p = self.face_pixels
        return (p[base], p[base + 1], p[base + 2], p[base + 3])

    def iris_pixel(self, x: int, y: int) -> tuple[int, int, int]:
        base = (y * self.iris_w + x) * 3
        p = self.iris_pixels
        return (p[base], p[base + 1], p[base + 2])

    def test_png_header_chunks_and_crc_validity(self) -> None:
        self.assertEqual((self.face_w, self.face_h, self.face_c), (TEST_SIZE_PX, TEST_SIZE_PX, 4))
        self.assertEqual((self.iris_w, self.iris_h, self.iris_c), (TEST_SIZE_PX, TEST_SIZE_PX, 3))
        # Face SDF is sampled in sRGB; Iris HDMF is linear data (silk.rs::LinearMaps::linear_data_map).
        self.assertIn("sRGB", self.face_chunks)
        self.assertNotIn("sRGB", self.iris_chunks)
        self.assertEqual(self.face_chunks[0], "IHDR")
        self.assertEqual(self.face_chunks[-1], "IEND")
        self.assertEqual(self.iris_chunks[0], "IHDR")
        self.assertEqual(self.iris_chunks[-1], "IEND")

        # Verify a single flipped byte in IDAT trips CRC validation.
        corrupted = bytearray(self.face_png)
        corrupted[-20] ^= 0x01
        with self.assertRaises(AssertionError):
            decode_png(bytes(corrupted))

    def test_face_sdf_bilateral_symmetry(self) -> None:
        size = self.face_w
        for y in range(size):
            for x in range(size):
                r, g, b, a = self.face_pixel(x, y)
                mr, mg, mb, ma = self.face_pixel(size - 1 - x, y)
                self.assertEqual(r, mg, f"R/G mirror mismatch at ({x}, {y})")
                self.assertEqual(g, mr, f"G/R mirror mismatch at ({x}, {y})")
                self.assertEqual(b, mb, f"B blush mirror mismatch at ({x}, {y})")
                self.assertEqual(a, ma, f"A mask mirror mismatch at ({x}, {y})")

        # Opposite cheeks must favor opposite light directions (matches silk.rs).
        mid_y = int(0.65 * size)
        left_r, left_g, _, _ = self.face_pixel(int(0.28 * size), mid_y)
        right_r, right_g, _, _ = self.face_pixel(int(0.72 * size), mid_y)
        self.assertGreater(left_r, left_g + 40)
        self.assertGreater(right_g, right_r + 40)

    def test_face_sdf_monotonic_yaw_sweep_across_center(self) -> None:
        size = self.face_w
        x_start = int(0.15 * size)
        x_end = int(0.85 * size)
        for v in (0.34, 0.49, 0.62, 0.68, 0.725, 0.80, 0.88):
            y = int(v * size)
            r_row = [self.face_pixel(x, y)[0] for x in range(x_start, x_end)]
            g_row = [self.face_pixel(x, y)[1] for x in range(x_start, x_end)]
            with self.subTest(v=v):
                # R (left light) sweeps monotonically down left -> right.
                for a, b in zip(r_row, r_row[1:]):
                    self.assertGreaterEqual(a, b)
                # G (right light) sweeps monotonically up left -> right.
                for a, b in zip(g_row, g_row[1:]):
                    self.assertLessEqual(a, b)
                # Substantial sweep across the face span.
                self.assertGreater(r_row[0] - r_row[-1], 140)
                self.assertGreater(g_row[-1] - g_row[0], 140)

        # Verify silk.wesl::face_light() behavior at key yaw angles.
        # Full front (0 deg): cheeks & nose bridge stay lit, nose pocket stays dark (< 0.42).
        self.assertGreater(silk_face_sdf_d(self.face_pixels, size, 0.30, 0.66, 0.0), 0.04)
        self.assertGreater(silk_face_sdf_d(self.face_pixels, size, 0.70, 0.66, 0.0), 0.04)
        self.assertGreater(silk_face_sdf_d(self.face_pixels, size, 0.50, 0.64, 0.0), 0.04)
        self.assertLess(silk_face_sdf_d(self.face_pixels, size, 0.50, 0.725, 0.0), -0.02)

        # 90-degree side light: lit cheek > 0, opposite cheek < 0, clean cheek-contour flip.
        self.assertGreater(silk_face_sdf_d(self.face_pixels, size, 0.28, 0.66, -90.0), 0.25)
        self.assertLess(silk_face_sdf_d(self.face_pixels, size, 0.72, 0.66, -90.0), -0.15)
        self.assertGreater(silk_face_sdf_d(self.face_pixels, size, 0.72, 0.66, 90.0), 0.25)
        self.assertLess(silk_face_sdf_d(self.face_pixels, size, 0.28, 0.66, 90.0), -0.15)

        # Full backlight (180 deg): entire face falls smoothly into shadow.
        for u in (0.20, 0.35, 0.50, 0.65, 0.80):
            for v in (0.35, 0.65, 0.85):
                self.assertLess(silk_face_sdf_d(self.face_pixels, size, u, v, 180.0), 0.0)

        # Under-chin and brow cast shadow lower the centerline threshold below mid-cheek.
        mid_x = size // 2
        bridge_r = self.face_pixel(mid_x, int(0.64 * size))[0]
        brow_r = self.face_pixel(mid_x, int(0.49 * size))[0]
        chin_r = self.face_pixel(mid_x, int(0.94 * size))[0]
        self.assertGreater(bridge_r, brow_r)
        self.assertGreater(bridge_r, chin_r)

    def test_face_sdf_blush_and_mask_channels(self) -> None:
        size = self.face_w
        # B: cheek blush peaks on the cheeks and fades to 0 at corners.
        cheek_b = self.face_pixel(int(0.315 * size), int(0.695 * size))[2]
        corner_b = self.face_pixel(0, 0)[2]
        self.assertGreater(cheek_b, 180)
        self.assertEqual(corner_b, 0)

        # A: soft portrait mask is high at face center and low at corners/under-chin.
        center_a = self.face_pixel(size // 2, int(0.62 * size))[3]
        chin_a = self.face_pixel(size // 2, int(0.95 * size))[3]
        corner_a = self.face_pixel(0, 0)[3]
        self.assertGreater(center_a, 240)
        self.assertLess(chin_a, center_a - 60)
        self.assertEqual(corner_a, 0)

    def test_iris_hdmf_depth_range_and_recessed_uv(self) -> None:
        size = self.iris_w
        greens = [self.iris_pixels[i + 1] for i in range(0, len(self.iris_pixels), 3)]
        self.assertGreaterEqual(min(greens), int(gen.IRIS_MIN_GREEN_FLOOR * 255))
        self.assertEqual(max(greens), 255)

        # Outer limbal rim anchors at G = 255 (depth = 0.0); pupil recesses deeply.
        for x, y in ((0, 0), (size - 1, 0), (0, size - 1), (size // 2, 1), (1, size // 2)):
            r, g, b = self.iris_pixel(x, y)
            self.assertEqual(g, 255, f"limbus rim not anchored at ({x}, {y})")
            self.assertEqual(r, 0, f"specular lobe leaked outside iris at ({x}, {y})")
            self.assertEqual(b, 0, f"corneal accent leaked outside iris at ({x}, {y})")

        pupil_r, pupil_g, _ = self.iris_pixel(size // 2, size // 2)
        self.assertEqual(pupil_r, 0)
        self.assertLess(pupil_g, 36)  # depth > 0.85

        # Depth increases (G decreases) from limbus inward toward the pupil.
        ring_samples = [
            self.iris_pixel(int((0.5 + radius) * size), size // 2)[1]
            for radius in (0.47, 0.40, 0.30, 0.20, 0.05)
        ]
        for outer, inner in zip(ring_samples, ring_samples[1:]):
            self.assertGreater(outer, inner)

        # Lower caustic lobe in R is bright; secondary corneal catchlight in B peaks cleanly.
        caustic_r = self.iris_pixel(size // 2, int(0.81 * size))[0]
        self.assertGreater(caustic_r, 150)
        catchlight_b = self.iris_pixel(int(0.65 * size), int(0.34 * size))[2]
        self.assertGreater(catchlight_b, 200)

        # Exercise `silk.wesl::recessed_uv()` at an oblique 45-degree view angle.
        oblique = (0.7071, 0.0)
        facing = 0.7071
        rim_uv = silk_recessed_uv(self.iris_pixels, size, (0.97, 0.50), oblique, facing)
        self.assertAlmostEqual(rim_uv[0], 0.97, places=6)
        self.assertAlmostEqual(rim_uv[1], 0.50, places=6)

        pupil_uv = silk_recessed_uv(self.iris_pixels, size, (0.50, 0.50), oblique, facing)
        self.assertLess(pupil_uv[0], 0.46)  # Shifts opposite view_uv into the recessed bowl.
        self.assertGreater(pupil_uv[0], 0.30)
        self.assertAlmostEqual(pupil_uv[1], 0.50, places=4)

    def test_byte_for_byte_determinism(self) -> None:
        first = gen.build_maps(gen.DEFAULT_SIZE_PX)
        second = gen.build_maps(gen.DEFAULT_SIZE_PX)
        self.assertEqual(set(first.keys()), {gen.FACE_SDF_FILENAME, gen.IRIS_HDMF_FILENAME})
        for name in first:
            self.assertEqual(first[name], second[name], f"non-deterministic output for {name}")
            w, h, _, _, _ = decode_png(first[name])
            self.assertEqual((w, h), (gen.DEFAULT_SIZE_PX, gen.DEFAULT_SIZE_PX))

    def test_cli_write_check_and_validation(self) -> None:
        with TemporaryDirectory() as folder:
            out_dir = Path(folder)
            out, err = StringIO(), StringIO()
            with redirect_stdout(out), redirect_stderr(err):
                rc = gen.main(["--out-dir", str(out_dir), "--size", "64"])
            self.assertEqual((rc, err.getvalue()), (0, ""))
            self.assertIn(gen.FACE_SDF_FILENAME, out.getvalue())
            self.assertIn(gen.IRIS_HDMF_FILENAME, out.getvalue())

            # --check succeeds on freshly generated files.
            out, err = StringIO(), StringIO()
            with redirect_stdout(out), redirect_stderr(err):
                rc = gen.main(["--out-dir", str(out_dir), "--size", "64", "--check"])
            self.assertEqual((rc, err.getvalue()), (0, ""))
            self.assertIn("2 maps checked (64x64), 0 problems", out.getvalue())

            # Corrupting 1 byte fails --check.
            face_path = out_dir / gen.FACE_SDF_FILENAME
            raw = bytearray(face_path.read_bytes())
            raw[-10] ^= 0xFF
            face_path.write_bytes(bytes(raw))
            out, err = StringIO(), StringIO()
            with redirect_stdout(out), redirect_stderr(err):
                rc = gen.main(["--out-dir", str(out_dir), "--size", "64", "--check"])
            self.assertEqual(rc, 1)
            self.assertIn("differs from generator output", err.getvalue())

            # Deleting a file fails --check with missing report.
            face_path.unlink()
            out, err = StringIO(), StringIO()
            with redirect_stdout(out), redirect_stderr(err):
                rc = gen.main(["--out-dir", str(out_dir), "--size", "64", "--check"])
            self.assertEqual(rc, 1)
            self.assertIn("missing", err.getvalue())

        # Invalid sizes are rejected cleanly.
        for bad_size in (8, 63, 4096):
            with self.assertRaises(ValueError):
                gen.validate_size(bad_size)

    def test_shader_contract_matches_silk_wesl(self) -> None:
        shader = (TOOLS.parent / "crates/elnath_client/src/silk.wesl").read_text(
            encoding="utf-8"
        )
        for snippet in (
            "let face_map = textureSample(sweep, field_sampler, uv);",
            "let face = face_light(uv, local * sun, local * n, face_map.rg);",
            "let face_aux = face_map.ba;",
            "let field = mix(masks.r, masks.g, smoothstep(-0.06, 0.06, light.x));",
            "let d = field - 0.47 + facing * select(0.64, 0.05, facing > 0.0);",
            "let depth = 1.0 - green;",
            "let lobe = textureSample(sweep, field_sampler, uv).r;",
            "cornea = (0.30 * hdmf.b + corneal_highlights(in.uv, motion, light)) * clear;",
        ):
            self.assertIn(snippet, shader)

    def test_cli_subprocess_roundtrip_and_invalid_size(self) -> None:
        script = str(TOOLS / "generate_yura_face_maps.py")
        with TemporaryDirectory() as folder:
            run_gen = subprocess.run(
                [sys.executable, "-I", "-B", script, "--out-dir", folder, "--size", "64"],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(run_gen.returncode, 0, run_gen.stderr)
            run_chk = subprocess.run(
                [
                    sys.executable,
                    "-I",
                    "-B",
                    script,
                    "--out-dir",
                    folder,
                    "--size",
                    "64",
                    "--check",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(run_chk.returncode, 0, run_chk.stderr)
            self.assertIn("2 maps checked (64x64), 0 problems", run_chk.stdout)

            run_bad = subprocess.run(
                [sys.executable, "-I", "-B", script, "--out-dir", folder, "--size", "63"],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(run_bad.returncode, 2)
            self.assertIn("size must be even", run_bad.stderr)


if __name__ == "__main__":
    unittest.main()
