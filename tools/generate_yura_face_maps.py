#!/usr/bin/env python3
"""Clean-room anime Face SDF and Iris HDMF parallax texture generator for Yura.

Pure Python standard library only (zero Pillow/NumPy dependencies). Produces
deterministic, MIT-licensed, strictly SFW PNG maps tailored to Elnath's
`crates/elnath_client/src/silk.wesl` shader and Yura's UV layout:

1. `yura_face_sdf.png` (RGBA8, sRGB-tagged — sampled as sRGB by MToon/Silk):
   - R: left-side (`light.x < 0`) horizontal yaw shadow threshold in linear light
        encoded to sRGB, matching `silk.wesl::face_light()` (`custom != 0u`).
        Includes cheek-contour curvature, a crisp nose-wing shadow triangle with
        an under-nose pocket (~0.38 linear < 0.42 frontal split), and brow/
        under-chin cast shadow taper.
   - G: right-side (`light.x > 0`) horizontal yaw shadow threshold, exact mirror
        of R across `u = 0.5` (`G(x, y) == R(size - 1 - x, y)`).
   - B: bilaterally symmetric cheek blush and nose-tip warmth field (sRGB).
   - A: bilaterally symmetric soft portrait / brow-and-chin occlusion mask
        (linear alpha).

2. `yura_iris_hdmf.png` (RGB8, linear — no sRGB chunk, matching
   `silk.rs::LinearMaps::linear_data_map()` and `silk.wesl::recessed_uv()` / `iris_light`):
   - R: recessed iris stroma sheen and lower transmitted caustic lobe
        (sampled at parallax-recessed UV by `silk.wesl` for `iris_light`).
   - G: HDMF recessed depth (`depth = 1.0 - G`); `1.0` (255) anchors the flat
        corneal limbus (`r >= 0.455`) and recesses smoothly into the pupil bowl
        (`G ~ 0.08`, `depth ~ 0.92`).
   - B: unshifted corneal surface highlight accent (secondary catchlight,
        primary halo reinforcement, and lower tear-meniscus gloss; scaled by
        0.30 and added to `corneal_highlights()` in `silk.wesl`).

Usage:
    python -I -B tools/generate_yura_face_maps.py --out-dir DIR [--size 256]
    python -I -B tools/generate_yura_face_maps.py --out-dir DIR [--size 256] --check
"""

from __future__ import annotations

import argparse
from hashlib import sha256
from math import sqrt
from pathlib import Path
import struct
import sys
import zlib


DEFAULT_OUT_DIR = Path(__file__).resolve().parents[1] / "assets/textures/yura"
DEFAULT_SIZE_PX = 256
MIN_SIZE_PX = 16
MAX_SIZE_PX = 2048

FACE_SDF_FILENAME = "yura_face_sdf.png"
IRIS_HDMF_FILENAME = "yura_iris_hdmf.png"

PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
PNG_BIT_DEPTH = 8
PNG_COLOR_RGB = 2
PNG_COLOR_RGBA = 6
PNG_FILTER_SUB = 1
ZLIB_COMPRESSION_LEVEL = 9

# Face SDF shader constants aligned with `crates/elnath_client/src/silk.wesl`:
# At full front light (`facing = 1.0`), `d = field - 0.42` splits at 0.42 linear;
# at 90-degree side light (`facing = 0.0`), `d = field - 0.47` splits at 0.47 linear.
FACE_BASE_MIDLINE_LINEAR = 0.505
FACE_YAW_SLOPE_PER_UV = 1.22
FACE_CHEEK_CONVEXITY = 0.40
FACE_NOSE_POCKET_DEPTH = 0.190

# Yura `CS.face` UV landmarks (0..1, u = 0.5 centerline, v = 0 crown -> 1 chin).
FACE_FRINGE_TOP_V = 0.10
FACE_FRINGE_BOTTOM_V = 0.26
FACE_BROW_CENTER_V = 0.49
FACE_BROW_HALF_WIDTH_V = 0.055
FACE_CHEEK_APPLE_V = 0.65
FACE_CHEEK_APPLE_HALF_V = 0.085
FACE_NOSE_BRIDGE_TOP_V = 0.625
FACE_NOSE_TIP_V = 0.725
FACE_NOSE_WING_END_V = 0.735
FACE_NOSE_POCKET_END_V = 0.768
FACE_CHIN_START_V = 0.86
FACE_CHIN_END_V = 0.96

# HDMF iris constants aligned with `crates/elnath_client/src/silk.wesl::recessed_uv()`.
IRIS_PUPIL_RADIUS_UV = 0.150
IRIS_LIMBUS_RADIUS_UV = 0.455
IRIS_PUPIL_MIN_GREEN = 0.080
IRIS_BOWL_BASE_GREEN = 0.120
IRIS_STROMA_RELIEF_AMP = 0.025
IRIS_MIN_GREEN_FLOOR = 0.060


def clamp(value: float, low: float = 0.0, high: float = 1.0) -> float:
    if value < low:
        return low
    if value > high:
        return high
    return value


def smoothstep(edge0: float, edge1: float, x: float) -> float:
    if edge0 == edge1:
        return 0.0 if x < edge0 else 1.0
    t = clamp((x - edge0) / (edge1 - edge0))
    return t * t * (3.0 - 2.0 * t)


def smooth_bell(x: float, center: float, half_width: float) -> float:
    """C1-smooth symmetric bell in [0, 1], peaking at `center`."""
    d = abs(x - center) / half_width
    if d >= 1.0:
        return 0.0
    t = 1.0 - d * d
    return t * t


def smooth_ellipse(dx_norm: float, dy_norm: float) -> float:
    """C1-smooth elliptical falloff in [0, 1] using arithmetic only."""
    r2 = dx_norm * dx_norm + dy_norm * dy_norm
    if r2 >= 1.0:
        return 0.0
    t = 1.0 - r2
    return t * t * (3.0 - 2.0 * t)


def linear_to_srgb_u8(linear: float) -> int:
    """Convert linear light [0, 1] to 8-bit sRGB (matches `generate_textures.py`)."""
    lin = clamp(linear)
    if lin <= 0.0031308:
        srgb = 12.92 * lin
    else:
        srgb = 1.055 * (lin ** (1.0 / 2.4)) - 0.055
    return int(clamp(srgb) * 255.0 + 0.5)


def linear_to_u8(linear: float) -> int:
    """Convert linear [0, 1] to 8-bit unsigned byte with half-up rounding."""
    return int(clamp(linear) * 255.0 + 0.5)


def srgb_u8_to_linear(byte_val: int) -> float:
    """Exact inverse of sRGB 8-bit encoding for shader verification."""
    s = clamp(byte_val / 255.0)
    if s <= 0.04045:
        return s / 12.92
    return ((s + 0.055) / 1.055) ** 2.4


def validate_size(size_px: int) -> int:
    """Validate square texture size in pixels."""
    if not isinstance(size_px, int) or isinstance(size_px, bool):
        raise ValueError(f"size must be an integer, got {size_px!r}")
    if size_px < MIN_SIZE_PX or size_px > MAX_SIZE_PX:
        raise ValueError(
            f"size must be between {MIN_SIZE_PX} and {MAX_SIZE_PX} px, got {size_px}"
        )
    if size_px % 2 != 0:
        raise ValueError(f"size must be even for exact bilateral symmetry, got {size_px}")
    return size_px


def face_contour_shift_uv(v: float) -> float:
    """Vertical contour profile of the anime face shadow terminator in UV units."""
    forehead = 0.022 * smooth_bell(v, 0.34, 0.12)
    fringe_cast = -0.055 * (1.0 - smoothstep(FACE_FRINGE_TOP_V, FACE_FRINGE_BOTTOM_V, v))
    brow_cast = -0.045 * smooth_bell(v, FACE_BROW_CENTER_V, FACE_BROW_HALF_WIDTH_V)
    cheek_apple = 0.032 * smooth_bell(v, FACE_CHEEK_APPLE_V, FACE_CHEEK_APPLE_HALF_V)
    lip_soft = 0.008 * smooth_bell(v, 0.815, 0.045)
    under_chin = -0.105 * smoothstep(FACE_CHIN_START_V, FACE_CHIN_END_V, v)
    return forehead + fringe_cast + brow_cast + cheek_apple + lip_soft + under_chin


def eval_face_sdf_side_linear(s: float, v: float, contour_shift: float) -> float:
    """Evaluate one-sided horizontal yaw SDF threshold in linear light [0, 1].

    `s` is the signed UV offset toward the lit side (`+` lit cheek, `0` center,
    `-` shadow cheek). Every term is strictly monotone non-decreasing in `s`,
    guaranteeing a clean monotonic shadow sweep across the entire face.
    """
    s_curved = s + contour_shift
    base = (
        FACE_BASE_MIDLINE_LINEAR
        + FACE_YAW_SLOPE_PER_UV * s_curved
        + FACE_CHEEK_CONVEXITY * s * s
    )

    # Crisp anime nose-wing shadow triangle & under-nose pocket.
    # Uses `1 - smoothstep(-w_shadow, +w_lit, s)` subtracted from `base`,
    # whose derivative wrt `s` is strictly >= 0 (preserves monotonicity!).
    nose_v = (
        smoothstep(FACE_NOSE_BRIDGE_TOP_V, FACE_NOSE_TIP_V, v)
        * (1.0 - smoothstep(FACE_NOSE_WING_END_V, FACE_NOSE_POCKET_END_V, v))
    )
    if nose_v > 0.0:
        t_nose = clamp(
            (v - FACE_NOSE_BRIDGE_TOP_V) / (FACE_NOSE_TIP_V - FACE_NOSE_BRIDGE_TOP_V)
        )
        w_lit = 0.012 + 0.036 * t_nose
        w_shadow = 0.010 + 0.012 * t_nose
        nose_depression = FACE_NOSE_POCKET_DEPTH * nose_v * (
            1.0 - smoothstep(-w_shadow, w_lit, s)
        )
        base -= nose_depression

    return clamp(base)


def render_face_sdf_rgba(size_px: int = DEFAULT_SIZE_PX) -> bytes:
    """Render deterministic RGBA8 pixels for `yura_face_sdf.png`."""
    validate_size(size_px)
    inv_two_size = 1.0 / (2.0 * size_px)
    out = bytearray(size_px * size_px * 4)

    # Precompute integer-exact signed horizontal offsets so `du(x) == -du(size-1-x)`
    # holds bit-for-bit in IEEE-754 floating point.
    du_row = [(2 * x + 1 - size_px) * inv_two_size for x in range(size_px)]
    abs_du_row = [abs(du) for du in du_row]

    idx = 0
    for y in range(size_px):
        v = (2 * y + 1) * inv_two_size
        contour = face_contour_shift_uv(v)
        oval_y = (v - 0.53) / 0.44
        oval_y2 = oval_y * oval_y
        cheek_dy = (v - 0.695) / 0.068
        nose_dy = (v - 0.705) / 0.042
        brow_dy = (v - 0.475) / 0.052
        chin_fade = 0.35 * smoothstep(FACE_CHIN_START_V, FACE_CHIN_END_V, v)
        fringe_fade = 0.25 * (1.0 - smoothstep(0.12, 0.28, v))

        for x in range(size_px):
            du = du_row[x]
            adu = abs_du_row[x]

            # R: light from -X (lit side is u < 0.5, i.e., s = -du).
            # G: light from +X (lit side is u > 0.5, i.e., s = +du).
            r_lin = eval_face_sdf_side_linear(-du, v, contour)
            g_lin = eval_face_sdf_side_linear(du, v, contour)

            # B: symmetric cheek blush & subtle nose-tip warmth field.
            cheek_blush = smooth_ellipse((adu - 0.185) / 0.115, cheek_dy)
            nose_blush = 0.42 * smooth_ellipse(adu / 0.055, nose_dy)
            b_lin = clamp(0.85 * cheek_blush + nose_blush)

            # A: symmetric soft portrait & brow/chin occlusion mask.
            oval_x = adu / 0.385
            oval_r = sqrt(oval_x * oval_x + oval_y2)
            face_oval = 1.0 - smoothstep(0.72, 1.08, oval_r)
            brow_dip = 0.22 * smooth_ellipse((adu - 0.15) / 0.11, brow_dy)
            a_lin = clamp(face_oval * (1.0 - brow_dip - chin_fade - fringe_fade))

            out[idx] = linear_to_srgb_u8(r_lin)
            out[idx + 1] = linear_to_srgb_u8(g_lin)
            out[idx + 2] = linear_to_srgb_u8(b_lin)
            out[idx + 3] = linear_to_u8(a_lin)
            idx += 4

    return bytes(out)


def render_iris_hdmf_rgb(size_px: int = DEFAULT_SIZE_PX) -> bytes:
    """Render deterministic linear RGB8 pixels for `yura_iris_hdmf.png`."""
    validate_size(size_px)
    inv_two_size = 1.0 / (2.0 * size_px)
    inv_bowl_span = 1.0 / (IRIS_LIMBUS_RADIUS_UV - IRIS_PUPIL_RADIUS_UV)
    inv_pupil_r = 1.0 / IRIS_PUPIL_RADIUS_UV

    out = bytearray(size_px * size_px * 3)
    d_coords = [(2 * k + 1 - size_px) * inv_two_size for k in range(size_px)]
    uv_coords = [(2 * k + 1) * inv_two_size for k in range(size_px)]

    idx = 0
    for y in range(size_px):
        dy = d_coords[y]
        v = uv_coords[y]
        dy2 = dy * dy
        lower_dir = smoothstep(-0.08, 0.24, dy)
        meniscus_v = smoothstep(0.18, 0.34, dy)
        sec_dy = (v - 0.34) / 0.048
        sec_dy2 = sec_dy * sec_dy
        pri_dy = (v - 0.32) / 0.085
        pri_dy2 = pri_dy * pri_dy

        for x in range(size_px):
            dx = d_coords[x]
            u = uv_coords[x]
            r = sqrt(dx * dx + dy2)

            # Pure-arithmetic even cosine harmonics (cos 16t, cos 24t, cos 40t):
            # zero trig calls, zero seam at +-pi, exact left-right symmetry.
            if r > 1e-6:
                c1 = dx / r
                s1 = dy / r
                c2 = c1 * c1 - s1 * s1
                s2 = 2.0 * c1 * s1
                c4 = c2 * c2 - s2 * s2
                s4 = 2.0 * c2 * s2
                c8 = c4 * c4 - s4 * s4
                s8 = 2.0 * c4 * s4
                c16 = c8 * c8 - s8 * s8
                s16 = 2.0 * c8 * s8
                c24 = c16 * c8 - s16 * s8
                c32 = c16 * c16 - s16 * s16
                s32 = 2.0 * c16 * s16
                c40 = c32 * c8 - s32 * s8
                fiber = 0.45 * c16 + 0.35 * c24 + 0.20 * c40
            else:
                fiber = 0.0

            # G: HDMF recessed depth (1.0 = flat corneal surface/limbus,
            # smaller values = deeper recessed iris/pupil bowl).
            if r >= IRIS_LIMBUS_RADIUS_UV:
                g_lin = 1.0
            elif r <= IRIS_PUPIL_RADIUS_UV:
                p_norm = r * inv_pupil_r
                g_lin = IRIS_PUPIL_MIN_GREEN + (
                    IRIS_BOWL_BASE_GREEN - IRIS_PUPIL_MIN_GREEN
                ) * (p_norm * p_norm)
            else:
                rho = (r - IRIS_PUPIL_RADIUS_UV) * inv_bowl_span
                bowl = IRIS_BOWL_BASE_GREEN + (1.0 - IRIS_BOWL_BASE_GREEN) * smoothstep(
                    0.0, 1.0, rho * (0.65 + 0.35 * rho)
                )
                stroma_band = smoothstep(0.16, 0.22, r) * (
                    1.0 - smoothstep(0.38, 0.44, r)
                )
                g_lin = clamp(
                    bowl + IRIS_STROMA_RELIEF_AMP * stroma_band * fiber,
                    IRIS_MIN_GREEN_FLOOR,
                    1.0,
                )

            # R: recessed iris stroma sheen + lower transmitted caustic crescent.
            iris_ring = smoothstep(0.13, 0.19, r) * (1.0 - smoothstep(0.39, 0.445, r))
            if iris_ring > 0.0:
                lower_arc = lower_dir * (1.0 - smoothstep(0.10, 0.28, abs(r - 0.31)))
                collarette = 0.45 * (1.0 - smoothstep(0.0, 0.055, abs(r - 0.205)))
                r_lin = clamp(
                    iris_ring
                    * (0.28 + 0.72 * lower_arc + collarette)
                    * (0.74 + 0.26 * fiber)
                )
            else:
                r_lin = 0.0

            # B: unshifted corneal surface highlight accent (added at 0.30x in silk.wesl).
            cornea_mask = 1.0 - smoothstep(0.44, 0.47, r)
            if cornea_mask > 0.0:
                sec_dx = (u - 0.65) / 0.042
                d_sec = sqrt(sec_dx * sec_dx + sec_dy2)
                sec_dot = 1.0 - smoothstep(0.45, 1.0, d_sec)

                pri_dx = (u - 0.36) / 0.095
                d_pri = sqrt(pri_dx * pri_dx + pri_dy2)
                pri_halo = 0.35 * (1.0 - smoothstep(0.25, 1.0, d_pri))

                meniscus = 0.42 * meniscus_v * (
                    1.0 - smoothstep(0.0, 0.045, abs(r - 0.405))
                )
                b_lin = clamp((0.92 * sec_dot + pri_halo + meniscus) * cornea_mask)
            else:
                b_lin = 0.0

            out[idx] = linear_to_u8(r_lin)
            out[idx + 1] = linear_to_u8(g_lin)
            out[idx + 2] = linear_to_u8(b_lin)
            idx += 3

    return bytes(out)


def png_chunk(chunk_type: bytes, payload: bytes) -> bytes:
    """Encode a single PNG chunk with big-endian length and IEEE CRC-32."""
    crc = zlib.crc32(payload, zlib.crc32(chunk_type)) & 0xFFFFFFFF
    return struct.pack(">I", len(payload)) + chunk_type + payload + struct.pack(">I", crc)


def encode_png(
    width_px: int,
    height_px: int,
    pixels: bytes,
    channels: int,
    *,
    srgb: bool,
) -> bytes:
    """Encode raw 8-bit RGB or RGBA pixels into a valid PNG using zlib + struct."""
    if channels == 3:
        color_type = PNG_COLOR_RGB
    elif channels == 4:
        color_type = PNG_COLOR_RGBA
    else:
        raise ValueError(f"unsupported channel count: {channels}")
    stride = width_px * channels
    expected_bytes = height_px * stride
    if len(pixels) != expected_bytes:
        raise ValueError(
            f"pixel buffer length {len(pixels)} != expected {expected_bytes}"
        )

    # Apply PNG Sub filter (type 1) per scanline for compact, deterministic IDAT.
    raw = bytearray(height_px * (stride + 1))
    dst = 0
    for y in range(height_px):
        row_start = y * stride
        row = pixels[row_start : row_start + stride]
        raw[dst] = PNG_FILTER_SUB
        dst += 1
        raw[dst : dst + channels] = row[:channels]
        for i in range(channels, stride):
            raw[dst + i] = (row[i] - row[i - channels]) & 0xFF
        dst += stride

    ihdr = struct.pack(
        ">IIBBBBB",
        width_px,
        height_px,
        PNG_BIT_DEPTH,
        color_type,
        0,  # deflate compression
        0,  # adaptive filtering
        0,  # non-interlaced
    )
    chunks = [PNG_SIGNATURE, png_chunk(b"IHDR", ihdr)]
    if srgb:
        # Rendering intent 0 = perceptual.
        chunks.append(png_chunk(b"sRGB", b"\x00"))
    compressed = zlib.compress(bytes(raw), level=ZLIB_COMPRESSION_LEVEL)
    chunks.append(png_chunk(b"IDAT", compressed))
    chunks.append(png_chunk(b"IEND", b""))
    return b"".join(chunks)


def build_maps(size_px: int = DEFAULT_SIZE_PX) -> dict[str, bytes]:
    """Generate both PNG files in memory and return `{filename: png_bytes}`."""
    validate_size(size_px)
    face_pixels = render_face_sdf_rgba(size_px)
    iris_pixels = render_iris_hdmf_rgb(size_px)
    return {
        FACE_SDF_FILENAME: encode_png(size_px, size_px, face_pixels, 4, srgb=True),
        IRIS_HDMF_FILENAME: encode_png(size_px, size_px, iris_pixels, 3, srgb=False),
    }


def check_maps(maps: dict[str, bytes], out_dir: Path) -> list[str]:
    """Compare generated PNG bytes against files on disk and return error lines."""
    errors: list[str] = []
    for name, expected in maps.items():
        path = out_dir / name
        if not path.is_file():
            errors.append(f"{name}: missing in {out_dir}")
        elif path.read_bytes() != expected:
            errors.append(f"{name}: differs from generator output")
    return errors


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Generate clean-room Yura anime Face SDF and Iris HDMF PNG maps."
    )
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=DEFAULT_OUT_DIR,
        help="output directory for generated PNGs",
    )
    parser.add_argument(
        "--size",
        type=int,
        default=DEFAULT_SIZE_PX,
        help=f"square texture size in pixels (even, {MIN_SIZE_PX}..{MAX_SIZE_PX}, default {DEFAULT_SIZE_PX})",
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="verify existing files in --out-dir match generator output without writing",
    )
    args = parser.parse_args(argv)
    try:
        validate_size(args.size)
    except ValueError as exc:
        parser.error(str(exc))
    return args


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    maps = build_maps(args.size)
    if args.check:
        errors = check_maps(maps, args.out_dir)
        for error in errors:
            print(error, file=sys.stderr)
        print(f"{len(maps)} maps checked ({args.size}x{args.size}), {len(errors)} problems")
        return int(bool(errors))

    args.out_dir.mkdir(parents=True, exist_ok=True)
    for name, data in maps.items():
        (args.out_dir / name).write_bytes(data)
        print(f"{sha256(data).hexdigest()}  {len(data):>7}  {name}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
