"""Generate the original MIT Victorian PBR sheets under assets/textures/victorian.

Each material writes albedo (sRGB), normal (linear, OpenGL +Y up) and orm (linear,
R occlusion, G roughness, B metallic). Bevy 0.20.1 reads the same channels:
`occlusion_texture` samples .r and `metallic_roughness_texture` samples .g and .b.

Base materials (`cobble`, `brick`, `plaster`, `timber`, `slate`) stay byte-identical
to committed assets by default. Optional flags add `--silver-palace-detail`
(high-contrast mortar micro-puddles and weathered stone normal detail), `--seed`,
and the procedural `wrought_iron_brass` Victorian architectural trim sheet.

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
import os
from pathlib import Path
import struct
import sys
import tempfile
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


# Materials. Each returns height in texels, sRGB albedo, roughness, direct occlusion
# and optional metallic (omitted or None for dielectrics).

def cobble(seed=0):
    """Granite setts, ten uneven courses with domed, worn tops."""
    s = seed * 1009
    rows = irregular(11 + s, 10, 0.07, 25.0)
    breaks = [irregular(1200 + s + r, 7 + (rand(13 + s, r) < 0.45), 0.13, rand(14 + s, r) * 60.0)
              for r in range(10)]
    wander = [a * 2.6 for a in fbm(15 + s, 14, 14, 3)], [a * 2.6 for a in fbm(16 + s, 14, 14, 3)]
    cells = courses(rows, breaks, 6.5, 13.0, 0.045, 17 + s, wander)
    broad, rough, fine = fbm(18 + s, 6, 6, 3), fbm(19 + s, 28, 28, 3), noise(20 + s, 150, 150)
    flecks = speckle(21 + s)
    stones = []
    for key in range(len({cell[1] for cell in cells})):
        tone = 70.0 + 15.0 * spread(22 + s, key)
        warm = 3.5 * spread(23 + s, key)
        stones.append(((tone + warm, tone + 1.0, tone + 5.0 - warm), 0.8 * spread(24 + s, key),
                       0.032 * spread(25 + s, key), 0.032 * spread(26 + s, key), 0.05 * spread(27 + s, key)))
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


def brick(seed=0):
    """London brick in Flemish bond, fourteen courses of three repeats."""
    s = seed * 1009
    course, repeat = N / 14, N / 3
    rows = [18.0 + course * r for r in range(14)]
    breaks = []
    for r in range(14):
        # Centre each header over the stretcher below.
        shift = 21.0 + (repeat / 2 if r % 2 else 0.0)
        cuts = []
        for c in range(3):
            left = shift + repeat * c
            cuts += [left + 1.2 * spread(31 + s, r, c), left + repeat * 2 / 3 + 1.2 * spread(32 + s, r, c)]
        breaks.append(cuts)
    wander = [a * 1.5 for a in fbm(33 + s, 40, 40, 2)], [a * 1.3 for a in fbm(34 + s, 40, 40, 2)]
    cells = courses(rows, breaks, 5.0, 2.6, 0.012, 35 + s, wander)
    broad, rough, fine = fbm(36 + s, 4, 4, 4), fbm(37 + s, 34, 34, 3), noise(38 + s, 170, 170)
    streak, gate, grains = fbm(39 + s, 17, 2, 2), noise(40 + s, 3, 3), speckle(41 + s)
    # Muted terracotta, dusty red, umber, charcoal umber and burnt headers.
    clays = ((112, 80, 68), (118, 90, 78), (97, 74, 65), (80, 67, 62), (67, 62, 62))
    bricks = []
    for key in range(14 * 6):
        header = key % 2
        pick = rand(42 + s, key)
        clay = clays[4 if header and pick < 0.34 else int(pick * 3.99)]
        tone = 6.0 * spread(43 + s, key)
        bricks.append((tuple(c + tone for c in clay), 0.45 * spread(44 + s, key),
                       0.012 * spread(45 + s, key), 0.02 * spread(46 + s, key),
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


def plaster(seed=0):
    """Lime render lined out as ashlar, four courses of two blocks."""
    s = seed * 1009
    rows = [52.0 + 128.0 * r for r in range(4)]
    breaks = [[70.0 + 128.0 * (r % 2) + 256.0 * c for c in range(2)] for r in range(4)]
    wander = [a * 0.8 for a in fbm(51 + s, 18, 18, 3)], [a * 0.8 for a in fbm(52 + s, 18, 18, 3)]
    cells = courses(rows, breaks, 3.0, 2.0, 0.0, 53 + s, wander)
    broad, trowel, rough = fbm(54 + s, 3, 3, 4), fbm(55 + s, 9, 7, 3), fbm(56 + s, 44, 44, 3)
    streak, drip, crack = fbm(57 + s, 26, 1, 3), noise(58 + s, 90, 3), fbm(59 + s, 4, 4, 5)
    gate, grains = noise(60 + s, 5, 5), speckle(61 + s)
    silver, taupe, grime = (145.0, 147.0, 151.0), (137.0, 133.0, 130.0), (83.0, 83.0, 83.0)
    height, color, gloss = [], [], []
    for (edge, key, _, dv), b, t, r, w, d, c, g, sp in zip(
            cells, broad, trowel, rough, streak, drip, crack, gate, grains):
        groove = 1.0 - smooth(-1.0, 4.2, edge)
        # Runs start under the joint above and thin out down the block.
        run = 1.0 - smooth(0.0, 100.0, dv + 62.0 - 26.0 * w)
        damp = clamp(smooth(-0.05, 0.75, w + 0.25 * d) * (0.35 + 0.65 * run) + 0.16 * run)
        hairline = (1.0 - smooth(0.006, 0.022, abs(c))) * smooth(0.12, 0.45, g)
        spall = smooth(0.52, 0.72, r + 0.45 * b)
        height.append(3.0 * (1.0 - groove) + 0.75 * t + 0.42 * r + 0.13 * sp
                      - 0.9 * hairline - 0.9 * spall)
        shade = 4.0 * spread(62 + s, key) + 5.0 * t + 5.0 * r + 3.0 * sp - 5.0 * spall
        base = blend(silver, taupe, smooth(-0.5, 0.6, b))
        dirt = clamp(0.50 * damp + 0.42 * groove + 0.45 * hairline + 0.10 * (b + 0.5))
        paint = blend(base, grime, dirt)
        color.append((paint[0] + shade, paint[1] + shade, paint[2] + shade))
        gloss.append(0.83 + 0.06 * r + 0.04 * t + 0.02 * sp + 0.07 * spall + 0.05 * groove
                     - 0.24 * damp)
    return height, color, gloss, None


def timber(seed=0):
    """Oiled oak planks. The grain and seams run along V."""
    s = seed * 1009
    rows = [44.0, 139.0, 251.0, 345.0, 459.0]
    breaks = [[at] for at in (118.0, 342.0, 205.0, 428.0, 66.0)]
    still = [0.0] * AREA
    wander = still, [a * 0.7 for a in fbm(72 + s, 10, 6, 2)]
    cells = courses(rows, breaks, 3.0, 1.5, 0.0, 73 + s, wander, vertical=True)
    bend, ripple = fbm(74 + s, 4, 2, 2), noise(75 + s, 14, 5)
    pore, fiber, broad = noise(76 + s, 190, 13), noise(77 + s, 120, 5), fbm(78 + s, 4, 3, 3)
    grains = speckle(79 + s)
    early, late, deep = (92.0, 70.0, 54.0), (57.0, 42.0, 33.0), (30.0, 25.0, 22.0)
    planks = []
    for key in range(5):
        planks.append((int(rand(80 + s, key) * N), int(rand(81 + s, key) * N), 26.0 * spread(82 + s, key),
                       0.80 + 0.26 * rand(83 + s, key), 0.5 * spread(84 + s, key), 0.007 * spread(85 + s, key)))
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


def slate(seed=0):
    """Welsh slate, eight lapped courses of six. Down the roof is down the image."""
    s = seed * 1009
    count, wide = 8, 6
    deep, broad_step = N / count, N / wide
    chip, riven, fine = fbm(91 + s, 30, 30, 2), fbm(92 + s, 9, 14, 4), noise(93 + s, 150, 150)
    broad, growth, spots = fbm(94 + s, 4, 4, 3), fbm(95 + s, 11, 11, 4), speckle(96 + s)
    blues = ((74, 82, 94), (66, 74, 87), (82, 87, 95), (77, 76, 87), (72, 80, 85))
    tiles = {}
    for r in range(count):
        for c in range(wide):
            tone = 6.0 * spread(97 + s, r, c)
            clay = blues[int(rand(98 + s, r, c) * 4.999)]
            tiles[r, c] = (
                tuple(v + tone for v in clay), 3.0 * spread(99 + s, r, c), 0.010 * spread(100 + s, r, c),
                int(rand(101 + s, r, c) * N), int(rand(102 + s, r, c) * N), 0.06 * spread(103 + s, r, c),
                0.045 * spread(104 + s, r, c), 0.8 * rand(105 + s, r, c))
    joints = [[(c + 0.5 * (r % 2) + 0.035 * spread(106 + s, r, c)) * broad_step + 23.0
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


def wrought_iron_brass(seed=0):
    """Victorian wrought-iron and antique-brass architectural trim sheet.

    Horizontal moldings, riveted strap bars with domed brass studs, and a central
    forged diamond lattice with eight-petal brass rosette medallions. Seamless on
    both axes using integer repeats across N and purely algebraic curves.
    """
    s = seed * 1009
    hammer = fbm(401 + s, 18, 18, 3)
    iron_grain = noise(402 + s, 24, 96)
    brass_brush = noise(403 + s, 16, 128)
    tarnish = fbm(404 + s, 8, 8, 4)
    oxide = fbm(405 + s, 28, 28, 3)
    fine = noise(406 + s, 140, 140)
    specks = speckle(407 + s)

    iron_base = (62.0, 65.0, 71.0)
    iron_edge = (86.0, 89.0, 95.0)
    iron_rust = (56.0, 44.0, 38.0)
    brass_base = (150.0, 126.0, 82.0)
    brass_bright = (168.0, 144.0, 96.0)
    brass_tarnish = (82.0, 68.0, 48.0)
    patina = (64.0, 76.0, 68.0)
    inv_sqrt2 = 0.7071067811865476

    height, color, gloss, direct, metallic = [], [], [], [], []
    for i in range(AREA):
        y, x = divmod(i, N)
        ham, ig, bb = hammer[i], iron_grain[i], brass_brush[i]
        tarn, ox, fn, sp = tarnish[i], oxide[i], fine[i], specks[i]

        # Base forged iron substrate; Y = 0 sits cleanly in the middle of the border band.
        h = 1.8 + 0.34 * ham + 0.14 * ig + 0.08 * fn + 0.04 * sp
        brass_mask = 0.0
        crown = 0.0
        wear = 0.0
        crevice = 0.0
        panel_recess = 0.0

        # Border shadow grooves framing the top/bottom continuous iron rail.
        border_groove = max(
            1.0 - smooth(0.0, 3.6, abs(y - 45.0)),
            1.0 - smooth(0.0, 3.6, abs(y - 467.0)),
        )
        h -= 1.0 * border_groove
        crevice = max(crevice, 0.85 * border_groove)

        # Upper and lower antique-brass molded fillet rails (Y = 48..88 and Y = 424..464).
        dm = min(abs(y - 68.0), abs(y - 444.0))
        if dm < 22.0:
            rail_in = smooth(20.0, 17.5, dm)
            fillet = smooth(19.0, 16.0, dm) * smooth(10.0, 12.2, dm)
            flute = (1.0 - smooth(0.0, 2.2, abs(dm - 9.6))) * rail_in
            torus_t = clamp(1.0 - (dm / 7.8) * (dm / 7.8))
            torus = sqrt(torus_t) if dm < 7.8 else 0.0
            # Thirty-two smooth pearl beads across N along the central brass torus.
            bx = ((x + 0.5) * 32.0 / N) % 1.0
            tri = 1.0 - abs(2.0 * bx - 1.0)
            bead = tri * tri * (3.0 - 2.0 * tri)
            h_rail = 1.65 * fillet + (2.6 + 0.72 * bead) * torus - 0.95 * flute
            h += h_rail + 0.07 * bb * rail_in
            brass_mask = max(brass_mask, rail_in)
            crown = max(crown, torus * (0.55 + 0.45 * bead) + 0.35 * fillet)
            crevice = max(crevice, 0.92 * flute + 0.45 * (1.0 - smooth(0.0, 2.5, abs(dm - 19.5))))

        # Riveted wrought-iron strap bars (Y = 96..164 and Y = 348..416) with brass studs.
        ds_top, ds_bot = abs(y - 130.0), abs(y - 382.0)
        if ds_top < 35.0 or ds_bot < 35.0:
            is_top = ds_top <= ds_bot
            ds = ds_top if is_top else ds_bot
            strap_in = smooth(28.5, 23.5, ds)
            strap_edge = smooth(30.5, 26.5, ds) * (1.0 - smooth(24.5, 20.5, ds))
            strap_moat = 1.0 - smooth(0.0, 3.2, abs(ds - 30.2))
            h += 1.45 * strap_in - 0.90 * strap_moat
            wear = max(wear, 0.75 * strap_edge)
            crevice = max(crevice, 0.85 * strap_moat)

            # Eight domed antique-brass studs per strap (64px pitch, staggered 16/48px).
            offset = 16.0 if is_top else 48.0
            rx = ((x - offset + 32.0) % 64.0) - 32.0
            ry = (y - 130.0) if is_top else (y - 382.0)
            rr = sqrt(rx * rx + ry * ry)
            if rr < 16.5:
                washer = 1.0 - smooth(0.0, 2.6, abs(rr - 12.6))
                h -= 0.95 * washer
                crevice = max(crevice, 0.90 * washer)
                if rr < 11.8:
                    stud_mask = smooth(11.8, 9.8, rr)
                    dome = sqrt(clamp(1.0 - (rr / 11.4) * (rr / 11.4)))
                    ring_notch = 1.0 - smooth(0.0, 1.3, abs(rr - 6.8))
                    h += (3.1 * dome - 0.25 * ring_notch) * stud_mask
                    brass_mask = max(brass_mask, stud_mask)
                    crown = max(crown, dome * stud_mask)
                    crevice = max(crevice, 0.35 * ring_notch * stud_mask)

        # Central Victorian wrought-iron diamond lattice and brass rosette panel (Y = 172..340).
        dp_y = abs(y - 256.0)
        if dp_y < 88.0:
            panel_in = smooth(82.0, 74.5, dp_y)
            frame_rim = 1.0 - smooth(0.0, 4.2, abs(dp_y - 80.5))
            panel_recess = panel_in
            h = h - 1.35 * panel_in + 0.55 * frame_rim
            wear = max(wear, 0.65 * frame_rim)
            crevice = max(crevice, 0.70 * (1.0 - smooth(0.0, 3.5, abs(dp_y - 75.5))))

            if panel_in > 0.0:
                # Four repeating diamond bays across N (128px pitch, shifted 32px from X=0).
                u = (x + 32.5) / 128.0
                v = (y - 256.0) / 128.0
                dp = abs(((u + v) % 1.0) - 0.5) * 128.0 * inv_sqrt2
                dn = abs(((u - v) % 1.0) - 0.5) * 128.0 * inv_sqrt2
                d_bar = dp if dp < dn else dn
                bar = smooth(8.6, 4.4, d_bar) * panel_in
                spine = smooth(4.6, 0.0, d_bar) * panel_in
                bar_moat = (1.0 - smooth(0.0, 2.8, abs(d_bar - 9.4))) * panel_in
                # Inner filigree diamond fillet floating inside each open bay.
                d_sub = abs(max(dp, dn) - 24.0)
                sub_bar = smooth(3.6, 1.2, d_sub) * panel_in * (1.0 - bar)
                h += 2.35 * bar + 0.65 * spine + 1.15 * sub_bar - 0.55 * bar_moat
                wear = max(wear, 0.80 * spine + 0.45 * sub_bar)
                crevice = max(crevice, 0.68 * bar_moat + 0.28 * panel_in * (1.0 - max(bar, sub_bar)))

                # Four eight-petal antique-brass rosette medallions at Y = 256, X = 32 + 128*k.
                mx = ((x - 32.0 + 64.0) % 128.0) - 64.0
                my = y - 256.0
                mr = sqrt(mx * mx + my * my)
                if mr < 36.0:
                    ax, ay = abs(mx), abs(my)
                    inv_r = 1.0 / (mr + 1e-6)
                    card = 1.0 - min(ax, ay) * inv_r
                    diag = 1.0 - abs(ax - ay) * inv_sqrt2 * inv_r
                    petal = smooth(0.56, 0.96, card if card > diag else diag)
                    r_outer = 21.5 + 6.2 * petal
                    ros_mask = smooth(r_outer + 1.6, r_outer - 1.4, mr)
                    ros_moat = (1.0 - smooth(0.0, 3.2, abs(mr - (r_outer + 2.2)))) * (1.0 - ros_mask)
                    inner_groove = (1.0 - smooth(0.0, 1.8, abs(mr - 11.2))) * ros_mask
                    boss = sqrt(clamp(1.0 - (mr / 9.2) * (mr / 9.2))) if mr < 9.2 else 0.0
                    petal_ridge = (0.70 + 0.95 * petal) * smooth(10.5, 14.0, mr) * ros_mask
                    h += (1.75 * ros_mask + petal_ridge + 1.55 * boss - 0.80 * inner_groove) - 0.70 * ros_moat
                    brass_mask = max(brass_mask, ros_mask)
                    crown = max(crown, (0.45 * petal + boss) * ros_mask)
                    crevice = max(crevice, 0.85 * ros_moat + 0.75 * inner_groove)

                # Smaller brass clasp collars at upper/lower lattice junctions (Y = 192, 320).
                kx = ((x - 96.0 + 64.0) % 128.0) - 64.0
                ky = min(abs(y - 192.0), abs(y - 320.0))
                kr = sqrt(kx * kx + ky * ky)
                if kr < 15.0:
                    clasp_moat = 1.0 - smooth(0.0, 2.2, abs(kr - 11.8))
                    clasp_mask = smooth(11.0, 8.8, kr) * panel_in
                    pin = sqrt(clamp(1.0 - (kr / 5.2) * (kr / 5.2))) if kr < 5.2 else 0.0
                    h += (1.85 + 1.15 * pin) * clasp_mask - 0.65 * clasp_moat * panel_in
                    brass_mask = max(brass_mask, clasp_mask)
                    crown = max(crown, (0.45 + 0.55 * pin) * clasp_mask)
                    crevice = max(crevice, 0.78 * clasp_moat * panel_in)

        # Oxidation, tarnish, and patina collect in crevices and noise pockets.
        iron_ox = clamp(0.18 * smooth(0.18, 0.72, ox + 0.35 * tarn) + 0.62 * crevice * (0.55 + 0.45 * smooth(-0.3, 0.6, ox)))
        brass_tarn = clamp(0.24 * smooth(0.05, 0.72, tarn + 0.25 * ox) * (1.0 - 0.55 * crown) + 0.68 * crevice)
        verdigris = clamp(crevice * smooth(0.22, 0.72, tarn + 0.3 * ox) * 0.48)

        # Forged iron albedo (unlit, muted charcoal with rubbed edges and dark oxide).
        iron_shade = 5.5 * ham + 3.5 * ig + 2.5 * fn + 1.8 * sp
        iron_col = blend(iron_base, iron_edge, clamp(0.55 * wear + 0.20 * smooth(0.2, 0.8, ham)))
        iron_col = blend(iron_col, iron_rust, iron_ox)
        iron_col = (iron_col[0] + iron_shade, iron_col[1] + iron_shade, iron_col[2] + iron_shade)

        # Antique brass albedo (muted warm bronze-gold with darkened tarnish in recesses).
        brass_shade = 4.0 * bb + 2.5 * fn + 1.5 * sp
        brass_col = blend(brass_base, brass_bright, clamp(0.65 * crown))
        brass_col = blend(brass_col, brass_tarnish, brass_tarn)
        brass_col = blend(brass_col, patina, verdigris)
        brass_col = (brass_col[0] + brass_shade, brass_col[1] + brass_shade, brass_col[2] + brass_shade)

        color.append(blend(iron_col, brass_col, brass_mask))

        # Roughness: burnished brass/iron crowns smooth, tarnished/oxidized crevices rough.
        iron_rough = 0.44 - 0.10 * wear + 0.06 * ham + 0.04 * ig + 0.46 * iron_ox + 0.18 * crevice
        brass_rough = 0.26 - 0.06 * crown + 0.04 * bb + 0.46 * brass_tarn + 0.24 * verdigris + 0.14 * crevice
        rough = iron_rough + (brass_rough - iron_rough) * brass_mask + 0.02 * fn
        gloss.append(max(0.16, min(0.95, rough)))

        # Metallic: high on clean iron & brass, drops sharply in rust/tarnish/crevices.
        iron_metal = clamp(0.91 - 0.74 * iron_ox - 0.16 * crevice)
        brass_metal = clamp(0.95 - 0.70 * brass_tarn - 0.20 * verdigris)
        metallic.append(iron_metal + (brass_metal - iron_metal) * brass_mask)

        # Direct occlusion for recessed lattice backing, flutes, and washer collars.
        direct.append(clamp(1.0 - 0.44 * crevice - 0.14 * panel_recess * (1.0 - max(brass_mask, wear))))
        height.append(h)

    return height, color, gloss, direct, metallic


MATERIALS = {"cobble": cobble, "brick": brick, "plaster": plaster, "timber": timber, "slate": slate}
OPTIONAL_MATERIALS = {"wrought_iron_brass": wrought_iron_brass}
ALL_MATERIALS = {**MATERIALS, **OPTIONAL_MATERIALS}


# Silver Palace detail helpers (opt-in high-contrast mortar micro-puddles & weathered normal detail).

def weathered_stone_detail(height, seed=0, strength=1.0, surface_mask=None):
    """Add toroidal micro-fissures, mineral pitting and shoulder chipping to a height field.

    Returns (detailed_height, fissure_mask), keeping all operations strictly algebraic
    and wrapped on N so tileability and cross-platform determinism are preserved.
    """
    s = seed * 1009
    rows = [height[i:i + N] for i in range(0, AREA, N)]
    vein_a = fbm(301 + s, 7, 7, 3)
    vein_b = fbm(302 + s, 22, 22, 2)
    patch = noise(303 + s, 5, 5)
    grain = fbm(304 + s, 48, 48, 2)
    pits = noise(305 + s, 128, 128)
    grit = speckle(306 + s)

    if surface_mask is None:
        local_avg = [v for row in blur(rows, 6) for v in row]
        masks = [smooth(-0.35, 0.25, h - avg) for h, avg in zip(height, local_avg)]
    else:
        masks = surface_mask

    detailed = []
    fissures = []
    idx = 0
    for y, row in enumerate(rows):
        above, below = rows[y - 1], rows[(y + 1) % N]
        for h, left, right, up, down in zip(row, row[-1:] + row, row[1:] + row[:1], above, below):
            mask = masks[idx]
            curv = h - 0.25 * (left + right + up + down)
            shoulder = smooth(0.03, 0.28, curv)
            p = patch[idx]
            crack1 = (1.0 - smooth(0.008, 0.048, abs(vein_a[idx]))) * smooth(-0.10, 0.45, p)
            crack2 = (1.0 - smooth(0.005, 0.032, abs(vein_b[idx]))) * smooth(0.10, 0.55, p)
            fissure = clamp(crack1 + 0.65 * crack2) * mask
            pit = smooth(0.32, 0.78, pits[idx] + 0.35 * grain[idx]) * mask
            chip = shoulder * smooth(0.15, 0.65, grain[idx] + 0.30 * grit[idx]) * mask
            dh = strength * (
                0.34 * grain[idx] * mask
                + 0.14 * pits[idx] * mask
                + 0.06 * grit[idx] * mask
                - 0.72 * fissure
                - 0.48 * pit
                - 0.55 * chip
            )
            detailed.append(h + dh)
            fissures.append(fissure)
            idx += 1
    return detailed, fissures


def mortar_micro_puddle_detail(height, color, gloss, seed=0, contrast=1.0, direct=None, puddle_scale=1.0):
    """Apply high-contrast mortar crevice darkening and pooled micro-puddles in recesses.

    Inside pooled pockets, height smoothly levels toward a flat local meniscus (producing
    calm water normals), roughness drops to a physically bounded wet sheen (>= 0.11), and
    porous stone/mortar darkens around the puddle and capillary damp rim. Dry mortar gains
    higher cavity contrast and crisp matte grit.
    """
    s = seed * 1009
    rows = [height[i:i + N] for i in range(0, AREA, N)]
    near_h = [v for row in blur(rows, 4) for v in row]
    far_h = [v for row in blur(rows, 11) for v in row]
    pool_broad = fbm(321 + s, 4, 4, 2)
    pool_edge = noise(322 + s, 18, 18)
    silt = noise(323 + s, 96, 96)

    water_tint = (34.0, 38.0, 44.0)
    height_out, color_out, gloss_out, direct_out, puddles = [], [], [], [], []
    for i in range(AREA):
        h, nh, fh = height[i], near_h[i], far_h[i]
        depth = max(0.0, fh - h)
        tight = max(0.0, nh - h)
        mortar = smooth(0.18, 1.35, depth + 0.55 * tight)
        deep_basin = smooth(0.55, 1.65, depth + 0.35 * tight)
        pe = pool_edge[i]
        pool_field = pool_broad[i] + 0.22 * pe
        puddle = clamp(deep_basin * smooth(0.22, 0.58, pool_field) * contrast * puddle_scale)
        damp_rim = clamp(smooth(0.28, 1.10, depth + 0.35 * tight)
                         * smooth(0.04, 0.42, pool_field) * contrast * puddle_scale)
        dry_mortar = mortar * (1.0 - puddle)

        # Level micro-bumps inside the puddle toward the smooth local meniscus.
        height_out.append(h + (nh - h) * (0.90 * puddle))

        # Darken dry mortar cavities for contrast, and darken wet stone/puddle pockets.
        r, g, b = color[i]
        dry_dark = 1.0 - 0.16 * contrast * dry_mortar
        grit_bump = 3.5 * silt[i] * dry_mortar
        c = (r * dry_dark + grit_bump, g * dry_dark + grit_bump, b * dry_dark + grit_bump)
        wet_dark = 1.0 - 0.22 * puddle - 0.10 * damp_rim * (1.0 - puddle)
        c = (c[0] * wet_dark, c[1] * wet_dark, c[2] * wet_dark)
        color_out.append(blend(c, water_tint, 0.14 * puddle))

        # Dry mortar stays rough; damp rim transitions; micro-puddle drops to calm wet sheen.
        g_dry = min(0.97, gloss[i] + 0.05 * contrast * dry_mortar)
        g_damp = g_dry - 0.14 * damp_rim * (1.0 - puddle)
        puddle_rough = 0.13 + 0.04 * (0.5 + 0.5 * pe)
        g_out = g_damp + (puddle_rough - g_damp) * puddle
        gloss_out.append(max(0.11, min(0.98, g_out)))

        ao_mult = 1.0 - 0.24 * contrast * mortar * (1.0 - 0.35 * puddle)
        base_ao = direct[i] if direct is not None else 1.0
        direct_out.append(clamp(base_ao * ao_mult))
        puddles.append(puddle)

    return height_out, color_out, gloss_out, direct_out, puddles


def apply_silver_palace_detail(name, height, color, gloss, direct, metallic=None, seed=0):
    """Apply material-aware Silver Palace weathering and mortar micro-puddle polish."""
    if name in ("cobble", "brick", "plaster", "slate"):
        stone_strength = 0.85 if name == "plaster" else 1.0
        puddle_contrast = 0.85 if name == "plaster" else 1.0
        puddle_scale = 0.30 if name == "plaster" else 1.0
        height, fissures = weathered_stone_detail(height, seed=seed, strength=stone_strength)
        # Subtle darkening inside newly carved micro-fissures.
        color = [
            (c[0] * (1.0 - 0.12 * f), c[1] * (1.0 - 0.12 * f), c[2] * (1.0 - 0.12 * f))
            for c, f in zip(color, fissures)
        ]
        gloss = [min(0.97, g + 0.06 * f) for g, f in zip(gloss, fissures)]
        height, color, gloss, direct, _ = mortar_micro_puddle_detail(
            height, color, gloss, seed=seed, contrast=puddle_contrast,
            direct=direct, puddle_scale=puddle_scale)
        return height, color, gloss, direct, metallic

    if name == "timber":
        height, _ = weathered_stone_detail(height, seed=seed, strength=0.45)
        height, color, gloss, direct, _ = mortar_micro_puddle_detail(
            height, color, gloss, seed=seed, contrast=0.65, direct=direct)
        return height, color, gloss, direct, metallic

    # Wrought-iron / antique-brass trim: crisp forged micro-pitting and damp filigree recesses.
    height, fissures = weathered_stone_detail(height, seed=seed, strength=0.55)
    height, color, gloss, direct, puddles = mortar_micro_puddle_detail(
        height, color, gloss, seed=seed, contrast=0.60, direct=direct)
    if metallic is not None:
        # Thin water film and micro-fissure oxide reduce bare metallic response slightly.
        metallic = [clamp(m * (1.0 - 0.25 * f - 0.35 * p))
                    for m, f, p in zip(metallic, fissures, puddles)]
    return height, color, gloss, direct, metallic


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


def render(name, *, silver_palace_detail=False, seed=0):
    """Return the raw RGB bytes of each map."""
    result = ALL_MATERIALS[name](seed=seed)
    if len(result) == 5:
        height, color, gloss, direct, metallic = result
    else:
        height, color, gloss, direct = result
        metallic = None
    if silver_palace_detail:
        height, color, gloss, direct, metallic = apply_silver_palace_detail(
            name, height, color, gloss, direct, metallic=metallic, seed=seed)
    rows = [height[i:i + N] for i in range(0, AREA, N)]
    shade = occlusion(rows, direct)
    orm = bytearray(3 * AREA)
    orm[0::3] = bytes(level(a * 255.0) for a in shade)
    orm[1::3] = bytes(level(g * 255.0) for g in gloss)
    if metallic is not None:
        orm[2::3] = bytes(level(m * 255.0) for m in metallic)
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


def build(name, *, silver_palace_detail=False, seed=0):
    """Return {file name: PNG bytes} for one material."""
    return {f"{name}_{kind}.png": png(pixels, kind == "albedo")
            for kind, pixels in render(
                name, silver_palace_detail=silver_palace_detail, seed=seed).items()}


def stale(sheets, folder, expected=None, *, check_orphans=True):
    """Compare generated sheets with a folder and list every difference."""
    errors = []
    for name, data in sheets.items():
        path = folder / name
        if not path.is_file():
            errors.append(f"{name}: missing")
        elif path.read_bytes() != data:
            errors.append(f"{name}: differs from the generator")
    if check_orphans:
        present = {path.name for path in folder.glob("*")} if folder.is_dir() else set()
        if expected is None:
            expected = set(sheets)
        errors += [f"{name}: not generated" for name in sorted(present - expected)]
    return errors


def write_png_atomic(path, data):
    """Write PNG bytes to a same-directory temp file and publish via os.replace."""
    if path.is_symlink():
        raise OSError(f"refusing to overwrite symlink: {path}")
    tmp_path = None
    try:
        with tempfile.NamedTemporaryFile(
            mode="wb",
            prefix=f".{path.name}.",
            suffix=".tmp",
            dir=path.parent,
            delete=False,
        ) as handle:
            tmp_path = Path(handle.name)
            handle.write(data)
        os.replace(tmp_path, path)
    except BaseException:
        if tmp_path is not None:
            tmp_path.unlink(missing_ok=True)
        raise


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true", help="compare without writing")
    parser.add_argument("--silver-palace-detail", action="store_true",
                        help="enable high-contrast mortar micro-puddles and weathered normal detail")
    parser.add_argument("--seed", type=int, default=0,
                        help="deterministic seed offset (0 matches committed sheets)")
    parser.add_argument("--all", action="store_true",
                        help="include optional trim sheets alongside base materials")
    parser.add_argument("materials", nargs="*", metavar="MATERIAL",
                        help=f"limit the run to some of: {', '.join(ALL_MATERIALS)}")
    parser.add_argument("--out", type=Path, default=OUT, help="output folder")
    args = parser.parse_args()
    if unknown := set(args.materials) - ALL_MATERIALS.keys():
        parser.error(f"unknown material: {', '.join(sorted(unknown))}")
    selected = args.materials or (list(ALL_MATERIALS) if args.all else list(MATERIALS))
    sheets = {}
    for name in selected:
        sheets.update(build(
            name, silver_palace_detail=args.silver_palace_detail, seed=args.seed))
    if args.check:
        errors = stale(sheets, args.out, check_orphans=not args.materials)
        for error in errors:
            print(error, file=sys.stderr)
        print(f"{len(sheets)} sheets checked, {len(errors)} problems")
        return int(bool(errors))
    args.out.mkdir(parents=True, exist_ok=True)
    for name, data in sheets.items():
        write_png_atomic(args.out / name, data)
        print(f"{sha256(data).hexdigest()}  {len(data):>7}  {name}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
