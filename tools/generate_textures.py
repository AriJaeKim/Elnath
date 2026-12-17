"""Original MIT Elnath paint sheets. Run with Python 3 and Pillow 12.2."""
from math import cos, sin, pi, hypot, exp, atan2
from pathlib import Path
from random import Random

from PIL import Image, ImageDraw

OUT = Path(__file__).resolve().parents[1] / "assets/textures"
N = 512
rng = Random(42)


def tint(rgb, amount):
    return tuple(max(0, min(255, round(c * amount))) for c in rgb)


def wrapped(draw, points, color):
    """Paint across repeat seams, including the corners."""
    xs, ys = zip(*points)
    for dx in ([0] + [N] * (min(xs) < 0) + [-N] * (max(xs) >= N)):
        for dy in ([0] + [N] * (min(ys) < 0) + [-N] * (max(ys) >= N)):
            draw.polygon([(round(x+dx), round(y+dy)) for x, y in points], color)


def ground(grass):
    base = (202, 215, 166) if grass else (222, 212, 199)
    pic = Image.new("RGB", (N, N), base)
    draw = ImageDraw.Draw(pic)
    for length, count in [(90, 270), (30, 1200), (9, 2000)]:
        for _ in range(count):
            x, y = rng.randrange(N), rng.randrange(N)
            w = length*rng.uniform(.35, 1)
            h = w*rng.uniform(.12, .42)
            wrapped(draw, [(x, y), (x+w*.4, y-h), (x+w, y-h*.7),
                           (x+w*.72, y), (x+w*.2, y+h*.23)],
                    tint(base, rng.uniform(.81 if grass else .91, 1.09)))
    if grass:
        for _ in range(460):
            x, y = rng.randrange(N), rng.randrange(N)
            for k in range(-1, 2):
                h = rng.uniform(5, 19)
                wrapped(draw, [(x, y), (x+4, y), (x+5+k*10, y-h), (x+k*4, y-h*.4)],
                        rng.choice(["#fcf1ac", "#b0c679", "#89aba2", "#fbfcdd"]))
    return pic


def masonry(roof):
    pic = Image.new("RGB", (N, N), "#786581" if roof else "#968592")
    draw = ImageDraw.Draw(pic)
    h = 64
    for row in range(8):
        y = row*h
        x = 32*(row % 2)
        widths = [64]*8 if roof else rng.sample([78, 92, 74, 118, 56, 94], 6)
        for w in widths:
            base = tint((226, 202, 201) if roof else (215, 211, 209), rng.uniform(.87, 1.11))
            edge = rng.randint(5, 12)
            def stroke(poly, intensity):
                wrapped(draw, [(x+a, y+b) for a, b in poly], tint(base, intensity))
            stroke([(1, 7), (edge, 1), (w-5, 1), (w-1, 8), (w-1, h-6),
                    (w-edge, h-1), (7, h-1), (1, h-edge)], .69)
            stroke([(2, edge), (edge, 2), (w-7, 2), (w-3, 6), (w-4, h-10),
                    (w-edge, h-6), (8, h-4), (2, h-edge)], 1)
            stroke([(3, 9), (edge, 2), (w-9, 2), (edge+3, 6), (5, 14), (3, 35)], 1.26)
            if roof:
                stroke([(4, 10), (13, 4), (20, 6), (17, 55), (6, 51)], 1.26)
                stroke([(34, 6), (59, 4), (58, 52), (45, 57)], .77)
                stroke([(5, 47), (29, 51), (58, 45), (54, 53), (23, 58), (7, 54)], 1.17)
            for _ in range(16):
                u, v = rng.randrange(7, w-20), rng.randrange(9, 53)
                stroke([(u,v), (u+7,v-3), (u+17,v-4), (u+6,v+1)], rng.uniform(.77, 1.19))
            x += w
    return pic


def timber():
    pic = Image.new("RGB", (N, N), "#b8a7a3")
    draw = ImageDraw.Draw(pic)
    for x in range(0, N, 64):
        draw.rectangle((x, 0, x+59, N), tint((211, 186, 170), rng.uniform(.9, 1.1)))
        draw.line((x+3, 0, x+3, N), "#fff0d4", 3)
        for _ in range(74):
            u = x+rng.randrange(6, 53)
            y, h = rng.randrange(N), rng.randrange(18, 136)
            wrapped(draw, [(u, y), (u+5, y+h*.3), (u, y+h), (u+1, y+h*.3)],
                    rng.choice(["#94798a", "#f4d8bf", "#c39789"]))
        y = rng.randrange(48, N-48)
        for r in [12, 8, 4]:
            draw.ellipse((x+30-r, y-r*3, x+30+r, y+r*3), outline="#987885", width=2)
    return pic


def leaves():
    pic = Image.new("RGBA", (N, N), (187, 177, 197, 0))
    draw = ImageDraw.Draw(pic)
    for i in range(225):
        a = i*2.4
        r = 202*rng.random()**.55
        x, y = 256+cos(a)*r, 256+sin(a)*r
        a += rng.uniform(-.8, .8)
        w = rng.uniform(18, 49)
        def point(u, v):
            return x+w*(u*cos(a)-v*sin(a)), y+w*(u*sin(a)+v*cos(a))
        base = tint((216, 215, 211), (1.16-y/870)*rng.uniform(.77, 1.29))
        draw.polygon([point(-1, 0), point(-.3, .52), point(.37, .4), point(1, 0),
                      point(.18, -.54), point(-.56, -.35)], base)
        draw.polygon([point(-1, 0), point(-.3, .52), point(.37, .4), point(1, 0)],
                     tint(base, 1.24))
        draw.line([point(-1, 0), point(.52, 0)], tint(base, .79), 2)
    return pic


def water():
    # RG = signed normal XZ remapped to [0,1], B = broken foam crests.
    pic = Image.new("RGB", (N, N))
    pixels = pic.load()
    for y in range(N):
        for x in range(N):
            u, v = x*2*pi/N, y*2*pi/N
            a, b = 3*u+7*v+sin(5*u), 2*u-11*v+sin(4*v)
            dx = ((3+5*cos(5*u))*cos(a)+2*cos(b))*.075
            dz = (7*cos(a)+(-11+4*cos(4*v))*cos(b))*.075
            length = hypot(dx, 1, dz)
            pixels[x,y] = (round(128+127*dx/length), round(128+127*dz/length),
                           255 if sin(a)+sin(b) > 1.35 and abs(cos(b)) < .28 else 0)
    return pic


def portrait():
    # Longitude increases toward +X. Each channel is the signed distance
    # to a lit cheek and nose bridge for one side light. Offset the brow
    # boundary under the long fringe. The importer samples in sRGB.
    def sweep(x, y, side):
        cheek = hypot(x - side*66, y - 296) - 66
        bridge = hypot(x - side*5, y - 302) - 13
        brow = hypot(x - side*57, y - 231) - (52 if side > 0 else 39)
        linear = max(0, min(1, .5 - min(cheek, bridge, brow)/158))
        srgb = 12.92*linear if linear <= .0031308 else 1.055*linear**(1/2.4) - .055
        return round(srgb*255)

    skin = Image.new("RGB", (N, N))
    sdf = Image.new("RGB", (N, N))
    for y in range(N):
        for x in range(N):
            u = abs(x-256)
            left, right = (sweep(x-256, y, side) for side in (-1, 1))
            sdf.putpixel((x,y), (left, right, 0))
            # A broad warm wash under the fringe, a peach bounce at the jaw
            # and a cooler, narrow occlusion layer below the eyes.
            cheek = exp(-((u-53)/33)**2 - ((y-346)/23)**2)
            lid = exp(-((u-37)/23)**2 - ((y-314)/10)**2)
            jaw = exp(-((y-480)/55)**2)
            fringe = max(0, min(1, (257+12*cos(x*.05)-y)/76))
            warmth = .62*fringe + .55*jaw + cheek
            skin.putpixel((x,y), (round(255-11*fringe-6*lid),
                                  round(236-68*warmth-19*lid),
                                  round(220-41*warmth-9*lid)))
    pen = ImageDraw.Draw(skin)
    for side in [-1, 1]:
        for offset in [46, 52, 58]:
            x = 256+side*offset
            pen.line((x, 354, x+4, 345), "#e87480", 2)
        pen.line([(256+side*u,v) for u,v in [(26,317),(44,318),(57,312)]], "#d18a85", 2)
        pen.ellipse((254+side*56,335,259+side*56,337), "#fff6df")
        pen.line([(256+side*u, v) for u, v in [(15,229),(34,222),(45,220),(54,225)]], "#4b2841", 5)
    pen.line([(242, 418), (249, 421), (256, 422), (264, 420), (270, 417)], "#873245", 3)
    pen.line([(249, 424), (262, 423)], "#ffa496", 2)
    pen.line([(255, 366), (258, 368)], "#d69283", 3)
    iris = Image.new("RGB", (256, 256), "#281339")
    pen = ImageDraw.Draw(iris)
    # Dark limbal rim, radial fibers and a caustic around the pupil.
    for y in range(256):
        for x in range(256):
            u, v = (x-128)/110, (y-128)/112
            r = hypot(u, v)
            if r > 1:
                continue
            a = atan2(v, u)
            fiber = sin(47*a+3*r) * cos(26*a-r) + .45*sin(102*a)
            light = (.5+.5*v) * min(1, (1-r)*8) * (.9+.1*fiber)
            shadow = max(0, min(1, (y-85+19*u*u)/8))
            light *= .32+.68*shadow
            arc = exp(-((r-.65-.035*fiber)/.11)**2)*light
            iris.putpixel((x,y), (round(36+58*arc), min(255,round(23+241*light+69*arc)),
                                  min(255,round(63+199*light+87*arc))))
    pen.ellipse((78, 26, 178, 173), "#46488b")
    pen.ellipse((82, 29, 174, 167), "#191639")
    pen.arc((49, 88, 207, 216), 23, 165, "#adfff3", 20)
    pen.ellipse((43, 39, 86, 79), "#aaf4ff")
    pen.ellipse((48, 42, 77, 68), "#ffffff")
    pen.ellipse((168, 140, 199, 169), "#fffed9")
    pen.ellipse((151, 174, 162, 185), "#ffffff")
    pen.polygon([(147,56),(156,76),(172,83),(156,90),(147,110),(140,90),(123,83),(140,76)], "white")
    return skin, sdf, iris


def strands():
    hair = Image.new("RGB", (N,N))
    mask = Image.new("RGB", (N,N))
    for y in range(N):
        for x in range(N):
            # All waves repeat at the back seam. Vary lock width and taper
            # the illuminated edge into fine strokes toward the tips.
            t = x*2*pi/N
            lock = 8*t + .62*sin(3*t+y*.009) + .43*sin(y*.014)
            ridge = cos(lock)
            fiber = cos(9*lock+.8*sin(23*t)) + .45*cos(17*lock)
            shade = .94 if ridge > .14 else .81 if ridge > -.76 else .65
            ink = max(0, (-ridge-.94)/.06)
            value = shade + .047*fiber + .09*max(0, sin(lock))**12 - .16*ink
            hair.putpixel((x,y), tint((244,240,255), value))
            center = 186 + 19*cos(4*t) + 9*sin(lock)
            width = 15 + 10*ridge + 3*fiber
            spec = max(0, min(1, (width-abs(y-center))/3))
            mask.putpixel((x,y), tint((255,255,255), (.12+.88*spec)*(1-ink)))
    return hair, mask


def textile(coat):
    pic = Image.new("RGB", (N,N))
    pen = ImageDraw.Draw(pic)
    for y in range(N):
        for x in range(N):
            phase = x*2*pi/N
            fold = cos(8*phase+.52*sin(phase*3)+.75*sin(y*.015+phase*2))
            value = 1 if fold > .2 else .9 if fold > -.67 else .74
            # Alternating over-under threads kept close in value at distance.
            weave = .018*cos(pi*(x if (x//4+y//4)%2 else y)/2)
            pic.putpixel((x,y), tint((247,248,255), value+weave))
    if coat:
        # Tonal jacquard chevrons and a staggered double seam on the jacket.
        for y in range(56, 399, 88):
            for x in range(-64, N, 64):
                left = x+(y//88%2)*32
                pen.line([(left,y),(left+32,y+34),(left+64,y)], "#c6c2d7", 4)
                pen.line([(left,y+7),(left+32,y+41),(left+64,y+7)], "#f7f5ff", 2)
        for x in (71, 76, 432, 437):
            pen.line((x, 0, x, 409), "#89829f", 3)
        for x in (81, 427):
            for y in range(3, 405, 13):
                pen.line((x,y,x,y+7), "#fff5d6", 2)
        for y in [411, 471]:
            pen.rectangle((0,y,N,y+8), "#695880")
            pen.rectangle((0,y+9,N,y+14), "#fff4ca")
        for x in range(0, N, 64):
            pen.polygon([(x,452),(x+32,370),(x+64,452),(x+32,431)], "#fff8d8")
    return pic


def gloss():
    # View-space hair highlight, broken into wedges like reflected skylight.
    pic = Image.new("RGB", (N, N))
    for x in range(N):
        y = 353+30*cos(x*pi/256)
        width = 16+6*cos(x*.084)+3*sin(x*.17)
        for v in range(int(y-width), int(y+width)):
            pic.putpixel((x,v), tint((255,240,255), min(1, x/65, (N-x)/65)))
    return pic


def generate(out):
    out.mkdir(parents=True, exist_ok=True)
    rng.seed(42)
    skin, sdf, iris = portrait()
    hair, mask = strands()
    for name, pic in [("meadow", ground(True)), ("plaster", ground(False)),
                      ("stone", masonry(False)), ("roof", masonry(True)),
                      ("timber", timber()), ("leaves", leaves()), ("water", water()),
                      ("face", skin), ("shift", sdf), ("iris", iris),
                      ("hair", hair), ("ring", mask), ("cloth", textile(False)),
                      ("coat", textile(True)), ("gloss", gloss())]:
        pic.save(out / f"{name}.png")


if __name__ == "__main__":
    generate(OUT)
