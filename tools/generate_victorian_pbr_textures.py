"""Generate the original MIT Victorian PBR sheets under assets/textures/victorian.

Each material writes albedo (sRGB), normal (linear, OpenGL +Y up) and orm (linear,
R occlusion, G roughness, B metallic). Bevy 0.20.1 reads the same channels:
`occlusion_texture` samples .r and `metallic_roughness_texture` samples .g and .b.

Output is byte-identical on every platform. The code uses integer hashes, float
+ - * / and sqrt, which IEEE 754 rounds exactly. It avoids sin, exp, pow, hypot and
`random`. The PNG encoder is local because zlib and zlib-ng compress differently.
"""

import argparse
from collections import Counter
from hashlib import sha256, shake_128
from heapq import heapify, heappop, heappush
from itertools import accumulate
from math import sqrt
from pathlib import Path
import struct
import sys
import zlib


OUT = Path(__file__).resolve().parents[1] / "assets/textures/victorian"
N = 512
AREA = N * N
MAPS = ("albedo", "normal", "orm")
SLOPE_LIMIT = 2.3  # Texels of height per texel. Keeps decoded normal Z above 0.39.
OCCLUSION_FLOOR = 0.22
PNG_BLOCK_ROWS = 32
MASK = 0xFFFFFFFF


# Deterministic fields. Every field is a flat row-major list that wraps at N.

def rand(seed, x=0, y=0):
    """Hash integers to [0, 1)."""
    h = (seed * 0x9E3779B1 ^ x * 0x85EBCA77 ^ y * 0xC2B2AE3D) & MASK
    h = ((h ^ h >> 15) * 0x2C1B3C6D) & MASK
    h = ((h ^ h >> 12) * 0x297A2D39) & MASK
    return (h ^ h >> 15) / 4294967296.0


def spread(seed, x=0, y=0):
    """Hash integers to [-1, 1)."""
    return rand(seed, x, y) * 2.0 - 1.0


def clamp(x):
    return 0.0 if x < 0.0 else 1.0 if x > 1.0 else x


def smooth(low, high, x):
    t = clamp((x - low) / (high - low))
    return t * t * (3.0 - 2.0 * t)


def blend(a, b, t):
    return (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t)


def gradient(seed, x, y):
    gx, gy = spread(seed, x, y), spread(seed + 7919, x, y)
    scale = 1.6 / (sqrt(gx * gx + gy * gy) + 1e-6)
    return gx * scale, gy * scale


def noise(seed, cx, cy):
    """Tileable gradient noise with cx by cy cells, roughly in [-1, 1]."""
    grid = [[gradient(seed, x, y) for x in range(cx)] for y in range(cy)]
    columns = []
    for x in range(N):
        t = (x + 0.5) * cx / N
        i = int(t)
        f = t - i
        columns.append((i, i + 1, f, f - 1.0, f * f * f * (f * (f * 6.0 - 15.0) + 10.0)))
    out = []
    for y in range(N):
        t = (y + 0.5) * cy / N
        j = int(t)
        v = t - j
        s = v * v * v * (v * (v * 6.0 - 15.0) + 10.0)
        a, b = [], []
        for (gx, gy), (hx, hy) in zip(grid[j], grid[(j + 1) % cy]):
            a.append(gx + (hx - gx) * s)
            b.append(gy * v + (hy * (v - 1.0) - gy * v) * s)
        a.append(a[0])
        b.append(b[0])
        for i, k, f, g, w in columns:
            left = a[i] * f + b[i]
            out.append(left + (a[k] * g + b[k] - left) * w)
    return out


def fbm(seed, cx, cy, octaves):
    total = noise(seed, cx, cy)
    gain, norm = 1.0, 1.0
    for octave in range(1, octaves):
        gain *= 0.5
        norm += gain
        layer = noise(seed + octave * 101, cx << octave, cy << octave)
        total = [a + b * gain for a, b in zip(total, layer)]
    # Octaves rarely peak together, so normalize by less than their sum.
    norm = 1.0 / (0.35 + 0.65 * norm)
    return [a * norm for a in total]


def speckle(seed):
    """Uncorrelated per-texel values in [-1, 1]."""
    return [b / 127.5 - 1.0 for b in shake_128(b"elnath victorian %d" % seed).digest(AREA)]


def courses(rows, breaks, joint, radius, skew, seed, warp, vertical=False):
    """Lay rounded blocks in wrapped rows.

    `rows` holds ascending row boundaries, `breaks` the block boundaries in each row.
    The last interval of both wraps. `warp` displaces the edges. Rows run along X, or
    along Y when `vertical`. Returns per-texel (edge distance, block, along, across),
    where the edge distance is positive inside a block and the offsets are from its
    centre.
    """
    row_at, block_at, blocks = [0] * N, [], []
    for r, start in enumerate(rows):
        stop = rows[r + 1] if r + 1 < len(rows) else rows[0] + N
        for v in range(int(start + 0.5), int(stop + 0.5)):
            row_at[v % N] = r
        line = [0] * N
        cuts = breaks[r]
        for c, left in enumerate(cuts):
            right = cuts[c + 1] if c + 1 < len(cuts) else cuts[0] + N
            for u in range(int(left + 0.5), int(right + 0.5)):
                line[u % N] = len(blocks)
            key = len(blocks)
            blocks.append((
                (left + right) / 2, (start + stop) / 2,
                (right - left - joint) / 2 - radius, (stop - start - joint) / 2 - radius,
                skew * spread(seed, key, 1), skew * spread(seed, key, 2),
            ))
        block_at.append(line)

    warp_u, warp_v = warp
    out = []
    half = N / 2
    for i in range(AREA):
        y, x = divmod(i, N)
        if vertical:
            x, y = y, x
        u, v = x + warp_u[i], y + warp_v[i]
        key = block_at[row_at[int(v + N) % N]][int(u + N) % N]
        cu, cv, hu, hv, su, sv = blocks[key]
        du = (u - cu + half) % N - half
        dv = (v - cv + half) % N - half
        qu = abs(du + su * dv) - hu
        qv = abs(dv + sv * du) - hv
        if qu > 0.0 and qv > 0.0:
            edge = radius - sqrt(qu * qu + qv * qv)
        else:
            edge = radius - (qu if qu > qv else qv)
        out.append((edge, key, du, dv))
    return out


def irregular(seed, count, jitter, offset):
    """Split the tile into `count` uneven intervals."""
    step = N / count
    return [offset + step * (i + jitter * spread(seed, i)) for i in range(count)]


# Materials. Each returns height in texels, sRGB albedo, roughness and direct occlusion.

def cobble():
    """Granite setts, ten uneven courses with domed, worn tops."""
    rows = irregular(11, 10, 0.07, 25.0)
    breaks = [irregular(1200 + r, 7 + (rand(13, r) < 0.45), 0.13, rand(14, r) * 60.0)
              for r in range(10)]
    wander = [a * 2.6 for a in fbm(15, 14, 14, 3)], [a * 2.6 for a in fbm(16, 14, 14, 3)]
    cells = courses(rows, breaks, 6.5, 13.0, 0.045, 17, wander)
    broad, rough, fine = fbm(18, 6, 6, 3), fbm(19, 28, 28, 3), noise(20, 150, 150)
    flecks = speckle(21)
    stones = []
    for key in range(len({cell[1] for cell in cells})):
        tone = 70.0 + 15.0 * spread(22, key)
        warm = 3.5 * spread(23, key)
        stones.append(((tone + warm, tone + 1.0, tone + 5.0 - warm), 0.8 * spread(24, key),
                       0.032 * spread(25, key), 0.032 * spread(26, key), 0.05 * spread(27, key)))
    grout = (43.0, 40.0, 36.0)
    moss = (47.0, 50.0, 36.0)
    height, color, gloss = [], [], []
    for (edge, key, du, dv), b, r, f, s in zip(cells, broad, rough, fine, flecks):
        base, lift, tu, tv, polish = stones[key]
        t = clamp(edge / 17.0)
        dome = 1.0 - (1.0 - t) * (1.0 - t)
        inside = smooth(-1.2, 1.6, edge)
        pit = smooth(0.34, 0.75, r)
        top = 2.2 + 4.6 * dome + lift + du * tu + dv * tv + 0.55 * r + 0.16 * f - 0.9 * pit
        bed = 0.55 * r + 0.5 * f + 0.25 * s
        height.append(bed + (top - bed) * inside)
        shade = 7.0 * b + 6.0 * r + 3.0 * f + (4.0 + 9.0 * (s > 0.93)) * s + 7.0 * dome - 8.0 * pit
        face = base[0] + shade, base[1] + shade, base[2] + shade
        dirt = blend(grout, moss, smooth(0.0, 0.6, b + 0.4 * r))
        grit = 6.0 * r + 5.0 * f + 4.0 * s
        color.append(blend((dirt[0] + grit, dirt[1] + grit, dirt[2] + grit), face, inside))
        worn = 0.60 - 0.25 * smooth(0.45, 1.0, dome) + polish + 0.06 * r + 0.05 * b + 0.14 * pit
        gloss.append(0.93 + 0.03 * f + (worn - 0.93 - 0.03 * f) * inside)
    return height, color, gloss, None


def brick():
    """London brick in Flemish bond, fourteen courses of three repeats."""
    course, repeat = N / 14, N / 3
    rows = [18.0 + course * r for r in range(14)]
    breaks = []
    for r in range(14):
        # Centre each header over the stretcher below.
        shift = 21.0 + (repeat / 2 if r % 2 else 0.0)
        cuts = []
        for c in range(3):
            left = shift + repeat * c
            cuts += [left + 1.2 * spread(31, r, c), left + repeat * 2 / 3 + 1.2 * spread(32, r, c)]
        breaks.append(cuts)
    wander = [a * 1.5 for a in fbm(33, 40, 40, 2)], [a * 1.3 for a in fbm(34, 40, 40, 2)]
    cells = courses(rows, breaks, 5.0, 2.6, 0.012, 35, wander)
    broad, rough, fine = fbm(36, 4, 4, 4), fbm(37, 34, 34, 3), noise(38, 170, 170)
    streak, gate, grains = fbm(39, 17, 2, 2), noise(40, 3, 3), speckle(41)
    # Muted terracotta, dusty red, umber, charcoal umber and burnt headers.
    clays = ((112, 80, 68), (118, 90, 78), (97, 74, 65), (80, 67, 62), (67, 62, 62))
    bricks = []
    for key in range(14 * 6):
        header = key % 2
        pick = rand(42, key)
        clay = clays[4 if header and pick < 0.34 else int(pick * 3.99)]
        tone = 6.0 * spread(43, key)
        bricks.append((tuple(c + tone for c in clay), 0.45 * spread(44, key),
                       0.012 * spread(45, key), 0.02 * spread(46, key),
                       0.66 if clay == clays[4] else 0.83))
    soot, lime, raw = (57.0, 53.0, 52.0), (120.0, 115.0, 106.0), (137.0, 104.0, 88.0)
    height, color, gloss = [], [], []
    for (edge, key, du, dv), b, r, f, w, g, s in zip(
            cells, broad, rough, fine, streak, gate, grains):
        base, lift, tu, tv, matte = bricks[key]
        chip = smooth(0.12, 0.62, r + 0.35 * b) * (1.0 - smooth(1.0, 7.5, edge))
        inside = smooth(-0.6, 1.0, edge - 1.4 * chip)
        t = clamp(edge / 4.5)
        pit = smooth(0.42, 0.8, r - 0.3 * f)
        top = 2.2 + 1.5 * (1.0 - (1.0 - t) * (1.0 - t)) + lift + du * tu + dv * tv
        top += 0.38 * r + 0.24 * f + 0.10 * s - 1.4 * chip - 1.1 * pit
        bed = 0.35 * r + 0.34 * f + 0.16 * s
        height.append(bed + (top - bed) * inside)
        damp = smooth(-0.15, 0.95, w + 0.45 * g)
        grime = clamp(0.24 + 0.42 * b + 0.16 * w)
        shade = 7.0 * r + 4.0 * f + 4.0 * s - 16.0 * pit
        face = blend(blend((base[0] + shade, base[1] + shade, base[2] + shade), raw, 0.35 * chip),
                     soot, 0.62 * grime)
        grit = 8.0 * r + 6.0 * f + 5.0 * s
        bedding = blend((lime[0] + grit, lime[1] + grit, lime[2] + grit), soot, 0.22 + 0.75 * grime)
        wet = 1.0 - 0.20 * damp
        paint = blend(bedding, face, inside)
        color.append((paint[0] * wet, paint[1] * wet, paint[2] * wet))
        face_gloss = matte + 0.06 * r + 0.03 * f + 0.10 * chip
        gloss.append(0.94 + (face_gloss - 0.94) * inside - 0.20 * damp)
    return height, color, gloss, None


def plaster():
    """Lime render lined out as ashlar, four courses of two blocks."""
    rows = [52.0 + 128.0 * r for r in range(4)]
    breaks = [[70.0 + 128.0 * (r % 2) + 256.0 * c for c in range(2)] for r in range(4)]
    wander = [a * 0.8 for a in fbm(51, 18, 18, 3)], [a * 0.8 for a in fbm(52, 18, 18, 3)]
    cells = courses(rows, breaks, 3.0, 2.0, 0.0, 53, wander)
    broad, trowel, rough = fbm(54, 3, 3, 4), fbm(55, 9, 7, 3), fbm(56, 44, 44, 3)
    streak, drip, crack = fbm(57, 26, 1, 3), noise(58, 90, 3), fbm(59, 4, 4, 5)
    gate, grains = noise(60, 5, 5), speckle(61)
    silver, taupe, grime = (145.0, 147.0, 151.0), (137.0, 133.0, 130.0), (83.0, 83.0, 83.0)
    height, color, gloss = [], [], []
    for (edge, key, _, dv), b, t, r, w, d, c, g, s in zip(
            cells, broad, trowel, rough, streak, drip, crack, gate, grains):
        groove = 1.0 - smooth(-1.0, 4.2, edge)
        # Runs start under the joint above and thin out down the block.
        run = 1.0 - smooth(0.0, 100.0, dv + 62.0 - 26.0 * w)
        damp = clamp(smooth(-0.05, 0.75, w + 0.25 * d) * (0.35 + 0.65 * run) + 0.16 * run)
        hairline = (1.0 - smooth(0.006, 0.022, abs(c))) * smooth(0.12, 0.45, g)
        spall = smooth(0.52, 0.72, r + 0.45 * b)
        height.append(3.0 * (1.0 - groove) + 0.75 * t + 0.42 * r + 0.13 * s
                      - 0.9 * hairline - 0.9 * spall)
        shade = 4.0 * spread(62, key) + 5.0 * t + 5.0 * r + 3.0 * s - 5.0 * spall
        base = blend(silver, taupe, smooth(-0.5, 0.6, b))
        dirt = clamp(0.50 * damp + 0.42 * groove + 0.45 * hairline + 0.10 * (b + 0.5))
        paint = blend(base, grime, dirt)
        color.append((paint[0] + shade, paint[1] + shade, paint[2] + shade))
        gloss.append(0.83 + 0.06 * r + 0.04 * t + 0.02 * s + 0.07 * spall + 0.05 * groove
                     - 0.24 * damp)
    return height, color, gloss, None


def timber():
    """Oiled oak planks. The grain and seams run along V."""
    rows = [44.0, 139.0, 251.0, 345.0, 459.0]
    breaks = [[at] for at in (118.0, 342.0, 205.0, 428.0, 66.0)]
    still = [0.0] * AREA
    wander = still, [a * 0.7 for a in fbm(72, 10, 6, 2)]
    cells = courses(rows, breaks, 3.0, 1.5, 0.0, 73, wander, vertical=True)
    bend, ripple = fbm(74, 4, 2, 2), noise(75, 14, 5)
    pore, fiber, broad = noise(76, 190, 13), noise(77, 120, 5), fbm(78, 4, 3, 3)
    grains = speckle(79)
    early, late, deep = (92.0, 70.0, 54.0), (57.0, 42.0, 33.0), (30.0, 25.0, 22.0)
    planks = []
    for key in range(5):
        planks.append((int(rand(80, key) * N), int(rand(81, key) * N), 26.0 * spread(82, key),
                       0.80 + 0.26 * rand(83, key), 0.5 * spread(84, key), 0.007 * spread(85, key)))
    # Plank, across, along, size. Offsets are from the plank's centre.
    knots = ((0, -14.0, 150.0, 7.0), (1, 20.0, -95.0, 9.0), (3, 8.0, 60.0, 8.0),
             (4, -22.0, -170.0, 6.0))
    height, color, gloss = [], [], []
    for i, (edge, key, along, across) in enumerate(cells):
        y, x = divmod(i, N)
        sx, sy, heart, tone, lift, tilt = planks[key]
        # Shift the shared fields so neighbouring planks do not match.
        j = (y + sy) % N * N + (x + sx) % N
        offset = across - heart
        phase = 40.0 + 0.0012 * offset * offset + 0.115 * offset + 1.9 * bend[j] + 0.28 * ripple[j]
        core = 0.0
        for plank, ku, kv, size in knots:
            if plank == key:
                a = (across - ku) / size
                b = (along - kv) / (size * 1.9)
                rr = a * a + b * b
                phase += 3.4 / (1.0 + rr)
                core = max(core, 1.0 - smooth(0.35, 1.5, rr))
        ring = phase - int(phase)
        ring = smooth(0.05, 0.80, ring) * (1.0 - smooth(0.86, 1.0, ring))
        # Finer rings between the main ones.
        hair = phase * 4.0 + 0.5 * fiber[j]
        hair = abs(2.0 * (hair - int(hair)) - 1.0)
        open_pore = smooth(0.22, 0.65, pore[j]) * (1.0 - 0.5 * ring)
        seam = 1.0 - smooth(-0.6, 1.2, edge)
        t = clamp(edge / 6.0)
        top = 1.6 + 2.0 * (1.0 - (1.0 - t) * (1.0 - t)) + lift + across * tilt
        top += 0.34 * ring + 0.12 * hair + 0.22 * fiber[j] + 0.05 * grains[i]
        top -= 0.50 * open_pore + 0.5 * core
        height.append(top * (1.0 - seam))
        paint = blend(early, late, 0.66 * ring + 0.20 * hair)
        shade = (tone + 0.09 * broad[j] + 0.07 * fiber[j] + 0.02 * grains[i]
                 - 0.20 * open_pore - 0.10 * (1.0 - t))
        paint = blend(paint, deep, clamp(0.72 * core + 0.90 * seam))
        color.append((paint[0] * shade, paint[1] * shade, paint[2] * shade))
        gloss.append(0.53 - 0.07 * ring - 0.03 * hair + 0.17 * open_pore + 0.05 * broad[j]
                     + 0.03 * fiber[j] + 0.10 * (1.0 - t) + 0.24 * seam + 0.08 * core)
    return height, color, gloss, None


def slate():
    """Welsh slate, eight lapped courses of six. Down the roof is down the image."""
    count, wide = 8, 6
    deep, broad_step = N / count, N / wide
    chip, riven, fine = fbm(91, 30, 30, 2), fbm(92, 9, 14, 4), noise(93, 150, 150)
    broad, growth, spots = fbm(94, 4, 4, 3), fbm(95, 11, 11, 4), speckle(96)
    blues = ((74, 82, 94), (66, 74, 87), (82, 87, 95), (77, 76, 87), (72, 80, 85))
    tiles = {}
    for r in range(count):
        for c in range(wide):
            tone = 6.0 * spread(97, r, c)
            clay = blues[int(rand(98, r, c) * 4.999)]
            tiles[r, c] = (
                tuple(v + tone for v in clay), 3.0 * spread(99, r, c), 0.010 * spread(100, r, c),
                int(rand(101, r, c) * N), int(rand(102, r, c) * N), 0.06 * spread(103, r, c),
                0.045 * spread(104, r, c), 0.8 * rand(105, r, c))
    joints = [[(c + 0.5 * (r % 2) + 0.035 * spread(106, r, c)) * broad_step + 23.0
               for c in range(wide)] for r in range(count)]
    lichen, moss, dirt = (112.0, 115.0, 101.0), (61.0, 66.0, 45.0), (38.0, 40.0, 43.0)
    height, color, gloss, direct = [], [], [], []
    for i in range(AREA):
        y, x = divmod(i, N)
        nick = chip[i]
        down = y + 0.5 + deep * 0.45
        first = int(down / deep)
        under = 99.0
        for course in (first - 1, first, first + 1, first + 2):
            r = course % count
            cuts = joints[r]
            u = (x + 0.5 - cuts[0]) % N
            c = wide - 1
            while c and u < cuts[c] - cuts[0]:
                c -= 1
            left = u - (cuts[c] - cuts[0])
            right = (cuts[c + 1] - cuts[0] if c + 1 < wide else N) - u
            gap = min(left, right) + 0.5 * nick
            base, tail, tilt, sx, sy, skew, matte, lift = tiles[r, c]
            middle = (left - right) / 2
            end = (course + 1) * deep + tail + middle * skew + 1.3 * nick
            end -= 0.55 * max(0.0, 5.0 - gap)
            if down >= end:
                under = min(under, down - end)
                continue
            if gap < 1.5:
                # Look through the joint to the course below.
                under = min(under, 1.5)
                continue
            break
        j = (y + sy) % N * N + (x + sx) % N
        split = riven[j]
        # Quantize part of the relief into the flat ledges of split stone.
        ledge = split * 4.0 + 8.0
        ledge = (int(ledge) + smooth(0.72, 1.0, ledge - int(ledge))) / 4.0 - 2.0
        reach = 1.0 - (end - down) / deep
        rim = 1.0 - smooth(0.0, 3.0, min(gap - 1.5, end - down))
        height.append(5.2 * reach + lift + middle * tilt + 1.0 * ledge + 0.25 * split
                      + 0.14 * fine[i] - 0.9 * rim)
        seam = 1.0 - smooth(0.0, 9.0, under)
        shade = (8.0 * split + 6.0 * ledge + 4.0 * broad[i] + 3.0 * fine[i] + 2.5 * spots[i]
                 + 5.0 * rim)
        paint = base[0] + shade, base[1] + shade, base[2] + shade
        paint = blend(paint, dirt, 0.55 * seam)
        crust = smooth(0.40, 0.62, growth[i] + 0.14 * fine[i]) * 0.55
        tuft = smooth(-0.05, 0.45, growth[N * N - 1 - i] + 0.2 * fine[i]) * seam * 0.7
        paint = blend(blend(paint, lichen, crust), moss, tuft)
        color.append(paint)
        gloss.append(0.56 + matte + 0.07 * split - 0.07 * broad[i] + 0.03 * fine[i]
                     + 0.26 * crust + 0.30 * tuft + 0.16 * seam)
        direct.append(1.0 - 0.52 * (1.0 - smooth(0.0, 8.0, under)))
    return height, color, gloss, direct


MATERIALS = {"cobble": cobble, "brick": brick, "plaster": plaster, "timber": timber, "slate": slate}


# Derived maps.

def box(rows, radius):
    """Wrapped horizontal box blur."""
    width = 2 * radius + 1
    out = []
    for row in rows:
        total = list(accumulate(row[-radius:] + row + row[:radius], initial=0.0))
        out.append([(b - a) / width for a, b in zip(total, total[width:])])
    return out


def blur(rows, radius):
    for _ in range(2):
        rows = box([list(c) for c in zip(*box(rows, radius))], radius)
        rows = [list(c) for c in zip(*rows)]
    return rows


def normal_map(rows):
    """Encode OpenGL tangent normals: +X right, +Y up the image, 128 is zero."""
    out = bytearray()
    limit = 1.0 / (SLOPE_LIMIT * SLOPE_LIMIT)
    for y, row in enumerate(rows):
        above, below = rows[y - 1], rows[(y + 1) % N]
        for left, right, up, down in zip(row[-1:] + row, row[1:] + row[:1], above, below):
            nx, ny = (left - right) * 0.5, (down - up) * 0.5
            steep = nx * nx + ny * ny
            soft = 1.0 + steep * limit
            # Compress steep steps, then normalize (nx, ny, 1).
            scale = 127.0 / sqrt(steep + soft)
            out += bytes((int(128.5 + nx * scale), int(128.5 + ny * scale),
                          int(128.5 + sqrt(soft) * scale)))
    return bytes(out)


def occlusion(rows, direct):
    """Darken texels that sit below their surroundings."""
    near, far = blur(rows, 3), blur(rows, 10)
    flat = []
    for row, a, b in zip(rows, near, far):
        for h, n, f in zip(row, a, b):
            hidden = 0.16 * max(0.0, n - h - 0.05) + 0.15 * max(0.0, f - h - 0.10)
            flat.append(1.0 / (1.0 + 1.6 * hidden))
    if direct:
        flat = [a * b for a, b in zip(flat, direct)]
    return [max(OCCLUSION_FLOOR, a) for a in flat]


def level(value):
    return 0 if value < 0.0 else 255 if value > 255.0 else int(value + 0.5)


def render(name):
    """Return the raw RGB bytes of each map."""
    height, color, gloss, direct = MATERIALS[name]()
    rows = [height[i:i + N] for i in range(0, AREA, N)]
    shade = occlusion(rows, direct)
    orm = bytearray(3 * AREA)  # Every surface is a dielectric, so metallic stays zero.
    orm[0::3] = bytes(level(a * 255.0) for a in shade)
    orm[1::3] = bytes(level(g * 255.0) for g in gloss)
    return {
        "albedo": bytes(level(c) for texel in color for c in texel),
        "normal": normal_map(rows),
        "orm": bytes(orm),
    }


# PNG with literal-only dynamic Huffman blocks.

def code_lengths(counts, limit):
    """Huffman lengths for the used symbols, at most `limit` bits."""
    while True:
        heap = [(count, symbol, (symbol,)) for symbol, count in sorted(counts.items())]
        heapify(heap)
        lengths = dict.fromkeys(counts, 0)
        while len(heap) > 1:
            a, b = heappop(heap), heappop(heap)
            for symbol in a[2] + b[2]:
                lengths[symbol] += 1
            heappush(heap, (a[0] + b[0], min(a[1], b[1]), a[2] + b[2]))
        if max(lengths.values()) <= limit:
            return lengths
        counts = {symbol: (count + 1) // 2 for symbol, count in counts.items()}


def codes(lengths):
    """Canonical codes as bit strings in stream order (RFC 1951, 3.2.2)."""
    out, code, last = {}, 0, 0
    for length, symbol in sorted((n, s) for s, n in lengths.items()):
        code <<= length - last
        out[symbol] = format(code, f"0{length}b")
        code, last = code + 1, length
    return out


def deflate(data, block):
    bits = []
    for start in range(0, len(data), block):
        part = data[start:start + block]
        lengths = code_lengths(Counter(part) | Counter({256: 1}), 15)
        # Two one-bit distance codes form the smallest complete unused table.
        table = [lengths.get(symbol, 0) for symbol in range(257)] + [1, 1]
        sizes = code_lengths(Counter(table), 7)
        size_codes, literals = codes(sizes), codes(lengths)
        final = start + block >= len(data)
        bits.append("1" if final else "0")
        # Dynamic block, HLIT 257, HDIST 2, HCLEN 19, least significant bit first.
        bits.append("01" + "00000" + "10000" + "1111")
        for symbol in (16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15):
            bits.append(format(sizes.get(symbol, 0), "03b")[::-1])
        bits += [size_codes[length] for length in table]
        bits += map(literals.__getitem__, part)
        bits.append(literals[256])
    stream = "".join(bits)
    return int(stream[::-1], 2).to_bytes((len(stream) + 7) // 8, "little")


def filtered(pixels):
    """Yield the Sub, Up and Average filtered scanlines, subtracting all bytes at once."""
    stride = 3 * N
    size = len(pixels)
    ones = int.from_bytes(b"\x01" * size, "little")
    high, low = ones * 0x80, ones * 0x7F
    x = int.from_bytes(pixels, "little")
    up = int.from_bytes(bytes(stride) + pixels[:-stride], "little")
    left = int.from_bytes(b"".join(
        bytes(3) + pixels[i:i + stride - 3] for i in range(0, size, stride)), "little")
    average = (left & up) + (((left ^ up) >> 1) & low)
    for kind, guess in ((1, left), (2, up), (3, average)):
        delta = ((x | high) - (guess & low)) ^ ((x ^ ~guess) & high)
        raw = delta.to_bytes(size, "little")
        yield b"".join(bytes((kind,)) + raw[i:i + stride] for i in range(0, size, stride))


def png(pixels, srgb):
    def chunk(kind, body):
        checksum = struct.pack(">I", zlib.crc32(kind + body))
        return struct.pack(">I", len(body)) + kind + body + checksum

    streams = [(deflate(raw, PNG_BLOCK_ROWS * (3 * N + 1)), raw) for raw in filtered(pixels)]
    packed, raw = min(streams, key=lambda pair: len(pair[0]))
    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", N, N, 8, 2, 0, 0, 0))
            + (chunk(b"sRGB", b"\0") if srgb else b"")
            + chunk(b"IDAT", b"\x78\x01" + packed + struct.pack(">I", zlib.adler32(raw)))
            + chunk(b"IEND", b""))


def build(name):
    """Return {file name: PNG bytes} for one material."""
    return {f"{name}_{kind}.png": png(pixels, kind == "albedo")
            for kind, pixels in render(name).items()}


def stale(sheets, folder):
    """Compare generated sheets with a folder and list every difference."""
    errors = []
    for name, data in sheets.items():
        path = folder / name
        if not path.is_file():
            errors.append(f"{name}: missing")
        elif path.read_bytes() != data:
            errors.append(f"{name}: differs from the generator")
    present = {path.name for path in folder.glob("*")} if folder.is_dir() else set()
    expected = {f"{name}_{kind}.png" for name in MATERIALS for kind in MAPS}
    errors += [f"{name}: not generated" for name in sorted(present - expected)]
    return errors


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true", help="compare without writing")
    parser.add_argument("materials", nargs="*", metavar="MATERIAL",
                        help=f"limit the run to some of: {', '.join(MATERIALS)}")
    parser.add_argument("--out", type=Path, default=OUT, help="output folder")
    args = parser.parse_args()
    if unknown := set(args.materials) - MATERIALS.keys():
        parser.error(f"unknown material: {', '.join(sorted(unknown))}")
    sheets = {}
    for name in args.materials or MATERIALS:
        sheets.update(build(name))
    if args.check:
        errors = stale(sheets, args.out)
        for error in errors:
            print(error, file=sys.stderr)
        print(f"{len(sheets)} sheets checked, {len(errors)} problems")
        return int(bool(errors))
    args.out.mkdir(parents=True, exist_ok=True)
    for name, data in sheets.items():
        (args.out / name).write_bytes(data)
        print(f"{sha256(data).hexdigest()}  {len(data):>7}  {name}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
