"""Original Elnath traveler and idle motion. Source and both GLBs are MIT (see LICENSE)."""
from copy import deepcopy
from collections import defaultdict
from math import ceil, cos, sin, pi, hypot, exp, isclose
from pathlib import Path
import json
import struct

OUT = Path(__file__).resolve().parents[1] / "assets/avatars"
nodes, origins, ids = [], [], {}
sides = [("left", 1), ("right", -1)]


# Author face details in portrait space. Scale both vertices and pivots so
# glance targets and spring motion share the same rest pose as the mesh.
HEAD_SCALE = .59
HEAD_WIDTH = .935


def portrait_point(x, y, z):
    return x*HEAD_SCALE*HEAD_WIDTH, 1.413+(y-1.364)*HEAD_SCALE, z*HEAD_SCALE


def bone(name, parent, x, y, z=0):
    index = len(nodes)
    ids[name] = index
    origin = (x, y, z)
    base = (0, 0, 0)
    if parent:
        base = origins[ids[parent]]
        nodes[ids[parent]].setdefault("children", []).append(index)
    origins.append(origin)
    nodes.append(dict(name=name, translation=[round(a-b, 6) for a, b in zip(origin, base)]))


bone("hips", None, 0, .85)
bone("spine", "hips", 0, .99)
bone("chest", "spine", 0, 1.17)
bone("neck", "chest", 0, 1.325)
bone("head", "neck", 0, 1.41)
for side, s in sides:
    bone(side+"Eye", "head", *portrait_point(s*.084, 1.539, .187))
    bone(side+"UpperArm", "chest", s*.165, 1.26)
    bone(side+"LowerArm", side+"UpperArm", s*.426, 1.26)
    bone(side+"Hand", side+"LowerArm", s*.658, 1.26)
    bone(side+"UpperLeg", "hips", s*.083, .826)
    bone(side+"LowerLeg", side+"UpperLeg", s*.083, .47)
    bone(side+"Foot", side+"LowerLeg", s*.083, .096)

# Every sleeve tube and band bends through one shared weight ramp, so nested
# layers follow the same surface instead of opening a wedge at the pivot.
ELBOW_START_M = .376
ELBOW_END_M = .476
ELBOW_RING_STEPS = 10  # One shared ring every 10 mm across the ramp.

humanoid = dict(humanBones={k: dict(node=v) for k, v in ids.items()})
BASE_SKELETON = deepcopy((nodes, origins, ids))
layered = False
palette = dict(ink="191629", hair="393153", lilac="9984e9", skin="ffd6b7", rose="ff425b",
               teal="058b91", gold="ffb423", cream="fff7e7", jade="39fff3", boot="37344a",
               face="ffffff", iris="ffffff", ivory="fffafa", lash="211426", sole="d6d4ee")
parts = defaultdict(lambda: ([], [], [], [], [], []))


def elbow_weight(along):
    """Forearm share at a distance from the body midline, in metres."""
    t = min(1., max(0., (along-ELBOW_START_M)/(ELBOW_END_M-ELBOW_START_M)))
    return t*t*(3-2*t)


def elbow_skin(side, along):
    """Joint and weight rows. Zero weights keep joint 0, as glTF requires."""
    upper, lower = ids[side+"UpperArm"], ids[side+"LowerArm"]
    w = elbow_weight(along)
    if w == 0:
        return (upper, 0, 0, 0), (1, 0, 0, 0)
    if w == 1:
        return (lower, 0, 0, 0), (1, 0, 0, 0)
    return (upper, lower, 0, 0), (1-w, w, 0, 0)


def elbow_rings(rows):
    """Split straight sleeve spans on the shared rings.

    Interpolate finished vertices, so the bind surface, UVs and shading stay put.
    """
    grid = [ELBOW_START_M + (ELBOW_END_M-ELBOW_START_M)*i/ELBOW_RING_STEPS
            for i in range(ELBOW_RING_STEPS+1)]
    out = rows[:1]
    for (a, lo), (b, hi) in zip(rows, rows[1:]):
        for cut in grid:
            if a < cut < b and not isclose(a, cut) and not isclose(cut, b):
                t = (cut-a)/(b-a)
                ring = []
                for near, far in zip(lo, hi):
                    point, normal, uv = (tuple(p*(1-t) + q*t for p, q in zip(v, w))
                                         for v, w in zip(near, far))
                    length = hypot(*normal)
                    ring.append((point, tuple(v/length for v in normal), uv))
                out.append((cut, ring))
        out.append((b, hi))
    return out


def face_grid(rings):
    """Concentrate samples around the portrait while keeping continuous UVs."""
    rows = []
    for lo, hi in zip(rings, rings[1:]):
        steps = ceil((hi[0]-lo[0])/.003) if 1.38 < hi[0] < 1.62 else 1
        for i in range(steps):
            rows.append(tuple(a+(b-a)*i/steps for a, b in zip(lo, hi)))
    # Refine only the front longitudes. Keep the original rear seam.
    columns = []
    for j in range(-24, 24):
        distance = abs(j+.5)
        steps = 6 if distance < 2 else 3 if distance < 8 else 1
        columns.extend(.5+(j+i/steps)/48 for i in range(steps))
    return [*rows, rings[-1]], [*columns, 1.]


def relief(x, y):
    """Forward displacement in unscaled portrait space."""
    def mound(cx, cy, w, h):
        return exp(-((abs(x)-cx)/w)**2 - ((y-cy)/h)**2)

    orbit = -.013*mound(.083, 1.54, .051, .032) + .007*mound(.076, 1.588, .055, .019)
    cheek = .009*mound(.097, 1.486, .05, .035)
    # Long, narrow dorsum. The shorter fall below the tip forms the underside.
    bridge = .013*mound(0, 1.514, .022, .045)
    tip = .021*mound(0, 1.486, .017, .010 if y < 1.486 else .024)
    wings = .004*mound(.017, 1.481, .011, .009)
    # Follow the smile at row 422 on the 512px face sheet.
    mouth = 1.438 + .004*(x/.027)**2
    lips = .006*mound(0, mouth+.005, .024, .005) + .005*mound(0, mouth-.006, .026, .005)
    chin = .009*mound(0, 1.397, .048, .019) - .003*mound(0, 1.419, .033, .008)
    return orbit + cheek + bridge + tip + wings + lips + chin


def sculpt(point, normal, forward):
    x, y, z = point
    nx, ny, nz = normal
    if forward > 0:
        # For z' = z + relief(x,y), the inverse transpose subtracts the
        # relief gradient times nz. Retain it at the orbit and centerline,
        # blending back to the smooth head on the broad cheek planes.
        h = .0005
        dx = (relief(x+h, y)-relief(x-h, y))/(2*h)
        dy = (relief(x, y+h)-relief(x, y-h))/(2*h)
        center = exp(-(x/.044)**2)
        socket = exp(-((abs(x)-.083)/.063)**2 - ((y-1.552)/.049)**2)
        fade = min(1., forward/.5)
        weight = fade*(.22 + .72*max(center, socket))
        nx -= weight*nz*dx
        ny -= weight*nz*dy
        z += fade*relief(x, y)
    nx /= HEAD_WIDTH
    length = hypot(nx, ny, nz)
    return (x, y, z), (nx/length, ny/length, nz/length)


def shape(joint, paint, rings, arm=0, n=16, layer="", ring_joints=None):
    """Sweep ellipse sections from bottom to top, or shoulder to cuff."""
    # Two rounds of corner cutting round the profile without overshooting
    # tapered tips. Retain the exact ends to keep seams and hems registered.
    if joint in ("head", "ponytail") and len(rings) >= 3 and paint not in ("gold", "jade", "lash"):
        n = 24
        for _ in range(2):
            middle = [tuple(a*(1-t) + b*t for a, b in zip(lo, hi))
                      for lo, hi in zip(rings, rings[1:]) for t in (.25, .75)]
            rings = [rings[0], *middle, rings[-1]]
    if paint == "face":
        rings, longitudes = face_grid(rings)
        n = len(longitudes)-1
        columns = [(t, 2*pi*t-pi) for t in longitudes]
    else:
        columns = [(j/n, 2*pi*j/n-pi) for j in range(n+1)]
    # Preserve independently removable primitives even when they share paint.
    if joint == "neck" and paint == "rose":
        layer = "scarf"
    elif joint == "chest" and not layer:
        layer = "jacket"
    elif joint == "ribbon" or joint == "head" and paint in ("jade", "gold", "rose", "boot"):
        layer = "headgear"
    points, normals, joints, indices, uvs, weights = parts[layer if layered else "", paint]
    start = len(points)
    rows = []
    for i, (y, x, z, w, d) in enumerate(rings):
        row = []
        lo, hi = rings[max(i-1, 0)], rings[min(i+1, len(rings)-1)]
        # Duplicate the hidden seam so the final triangle never interpolates
        # across the entire painted sheet.
        for j, (longitude, a) in enumerate(columns):
            u, v = sin(a), cos(a)
            dx, dy, dz, dw, dd = [hi[k]-lo[k] for k in (1, 0, 2, 3, 4)]
            nx, nz = u*d, v*w
            ny = -(nx*(dx+u*dw)+nz*(dz+v*dd))/dy if dy else 0
            length = hypot(nx, ny, nz)
            p = x+w*u, y, z+d*v
            normal = nx/length, ny/length, nz/length
            if paint == "face":
                p, normal = sculpt(p, normal, v)
            if joint.endswith("Eye"):
                # Wrap lids and corneas onto the cheeks instead of letting
                # the outer corner stand proud in profile.
                across = p[0]
                reach = .191 * (max(.1, 1-(across/.207)**2)**.5 - .914)
                p = across, y + .093*(abs(across)-.084), p[2] + reach
            if arm:
                p = arm*y, 1.26-arm*p[0], p[2]
                normal = arm*normal[1], -arm*normal[0], normal[2]
            height = (y-rings[0][0])/(rings[-1][0]-rings[0][0])
            uv = .5 + (p[0]-x)/.054 if paint == "iris" else longitude, 1-height
            if joint in ("head", "ponytail") or joint.endswith("Eye"):
                p = portrait_point(*p)
            row.append((p, normal, uv))
        rows.append((y, row))
    sleeve = joint.endswith(("UpperArm", "LowerArm"))
    if sleeve:
        rows = elbow_rings(rows)
    for i, (along, row) in enumerate(rows):
        if sleeve:
            skin, share = elbow_skin(joint[:-len("UpperArm")], along)
        else:
            skin, share = (ids[ring_joints[i] if ring_joints else joint], 0, 0, 0), (1, 0, 0, 0)
        for j, (p, normal, uv) in enumerate(row):
            points.append(p)
            normals.append(normal)
            joints.append(skin)
            weights.append(share)
            uvs.append(uv)
            if i and j < n:
                step = n+1
                l = start + (i-1)*step + j
                r = l+1
                indices.extend([l, r, l+step, r, r+step, l+step])


def oval(joint, color, x, y, z, w, h, d):
    shape(joint, color, [(y+h*sin(t), x, z, w*cos(t), d*cos(t))
                         for t in [i*1.56/5 for i in range(-5, 6)]], n=12)


def robe(joint, color, *sections):
    shape(joint, color, [(y, 0, 0, w, d) for y, w, d in sections], n=24)


def band(joint, paint, x, z, y0, y1, w, d):
    shape(joint, paint, [(y0, x, z, w, d), (y1, x, z, w, d)])


def badge(joint, paint, x, y, z, w, h, d, tilt=0):
    """Chamfered equipment panel with optional side rake."""
    shape(joint, paint, [(y+t*h, x+t*tilt, z, w*k, d*k)
                         for t, k in [(-1,.02), (-.91,.91), (-.75,1), (.75,1),
                                      (.91,.91), (1,.02)]], n=8)


def jacket():
    # Fitted undersuit, high collar, split bomber with a folded cream lining.
    robe("spine", "ink", (.837,.148,.102), (.919,.128,.092), (.995,.112,.079),
         (1.057,.12,.084), (1.186,.155,.116), (1.248,.165,.098), (1.307,.071,.06))
    robe("neck", "skin", (1.265,.058,.054), (1.41,.047,.047), (1.485,.063,.063))
    robe("neck", "ink", (1.289,.084,.07), (1.354,.062,.062), (1.393,.065,.061))
    robe("neck", "gold", (1.364,.066,.063), (1.374,.067,.063))
    robe("neck", "rose", (1.256,.106,.079), (1.321,.131,.105), (1.355,.077,.072))
    robe("chest", "cream", (1.061,.137,.09), (1.106,.151,.108), (1.183,.167,.124),
         (1.242,.157,.104), (1.279,.088,.073))
    robe("chest", "ink", (1.049,.138,.092), (1.079,.143,.1))
    for s in (1, -1):
        # Shoulder panels flare away from the fitted waist.
        shape("chest", "teal", [(1.019, s*.128, -.008, .045,.085),
              (1.057, s*.116, -.002, .072,.116), (1.146,s*.127,0,.052,.127),
              (1.251,s*.121,-.003,.091,.117), (1.301,s*.104,-.014,.075,.1),
              (1.326,s*.065,-.03,.041,.061)])
        shape("chest", "boot", [(1.039,s*.089,.079,.011,.014),
              (1.154,s*.089,.114,.022,.016), (1.222,s*.062,.109,.047,.021),
              (1.283,s*.089,.081,.042,.033), (1.344,s*.135,.05,.01,.017)])
        shape("chest", "gold", [(1.056,s*.08,.094,.004,.006),
              (1.151,s*.068,.121,.005,.008), (1.223,s*.019,.129,.005,.006),
              (1.289,s*.081,.112,.004,.006)])
        badge("chest", "cream", s*.085, 1.231, .128, .009,.009,.005)
        shape("chest", "ink", [(.84,s*.184,-.138,.006,.005),
              (.93,s*.142,-.126,.045,.012), (1.205,s*.109,-.079,.065,.051)])
    # Padded hood and raised collar with visible lining and offset zip.
    oval("chest","teal",0,1.281,-.091,.183,.103,.096)
    for sign in (-1, 1):
        shape("chest", "teal", [(1.201,sign*.107,.092,.019,.007),
              (1.27,sign*.129,.062,.047,.046),(1.347,sign*.144,.006,.038,.076),
              (1.387,sign*.111,-.039,.021,.044)])
        shape("chest", "cream", [(1.234,sign*.108,.107,.004,.007),
              (1.307,sign*.123,.086,.008,.018),(1.381,sign*.109,-.014,.006,.032)])
    for k in range(7):
        y = 1.075+.015*k
        badge("chest","sole",-.083+.002*k,y,.106+.003*k,.007,.003,.006)
    badge("chest","ink",-.145,1.152,.125,.026,.043,.006,-.003)
    for i in range(3):
        badge("chest","gold" if i==0 else "cream",-.143,1.138+.015*i,.133,.017,.004,.004,.006)
    # Back yoke and reflective chevrons, also visible in the chase camera.
    badge("chest", "teal", 0, 1.171,-.09,.13,.151,.047)
    for s in (1,-1):
        badge("chest","cream",s*.044,1.206,-.14,.018,.04,.005,s*.04)
        badge("chest","jade",s*.023,1.18,-.144,.012,.024,.005,s*.021)
    badge("chest","ink",-.002,1.17,.13,.018,.079,.007,.045)
    for i in range(3):
        # Enamel pin bars on the left lapel.
        badge("chest","jade" if i == 0 else "cream",.124,1.178-.014*i,.131,.018-.003*i,.004,.004,.006)
    badge("chest","gold",.023,1.219,.139,.025,.028,.007,.006)
    badge("chest","jade",.023,1.219,.146,.014,.017,.004,.004)
    # Quilted, folded scarf.
    shape("neck","rose",[(1.238,.036,.108,.01,.005),(1.278,.011,.084,.079,.039),
          (1.312,-.009,.061,.109,.054),(1.34,-.027,.054,.082,.025)])
    shape("neck","rose",[(1.255,-.031,.104,.004,.004),(1.297,.012,.102,.073,.031),
          (1.332,.034,.073,.079,.037),(1.355,.04,.045,.045,.029)])
    # Off-centre clasp and the two tails of the shoulder scarf.
    for i in range(2):
        shape("chest", "rose" if i == 0 else "boot",
              [(.638+.109*i, -.393-.04*i, -.253, .002,.002),
               (.808+.069*i,-.297-.071*i,-.238,.041,.014),
               (1.026,-.258-.039*i,-.186,.053,.022),
               (1.281,-.103,-.121,.042,.032), (1.329,-.058,-.056,.016,.019)], layer="scarf")
    # Belt, hanging utility flap, bright asymmetric buckle and radio.
    robe("hips","ink",(.786,.106,.088),(.821,.171,.112),(.861,.175,.123),(.936,.135,.098))
    robe("hips","boot",(.889,.161,.122),(.949,.144,.109))
    badge("hips","gold",-.027,.922,.122,.047,.03,.008,.01)
    badge("hips","ink",-.027,.922,.129,.033,.018,.006,.006)
    badge("hips","jade",-.027,.922,.135,.021,.006,.003,.003)
    badge("hips","ink",.14,.832,.081,.06,.084,.047,.01)
    badge("hips","teal",.142,.856,.123,.053,.038,.009,.004)
    badge("hips","gold",.139,.826,.138,.012,.02,.004)
    for x in (-.118,-.092,.089):
        badge("hips","cream",x,.924,.094,.008,.035,.007,.003)
    for i in range(2):
        shape("hips","gold" if i == 0 else "teal",
              [(.567+.066*i,-.176-.03*i,.087,.015,.006),
               (.618+.044*i,-.169-.031*i,.092,.017,.006),
               (.87,-.129-.015*i,.112,.016,.008)])


def limbs(side, s):
    x = s*.083
    thigh, leg, foot = side+"UpperLeg", side+"LowerLeg", side+"Foot"
    # Curved fitted trouser legs follow the knee, calf and ankle in profile.
    shape(thigh,"boot",[(.429,x,0,.045,.045),(.462,x,.012,.053,.059),
          (.514,x,.007,.055,.061),(.647,x,-.003,.075,.079),
          (.76,x,-.006,.089,.097),(.836,x,0,.089,.097),(.87,x,0,.072,.079)])
    shape(leg,"ink",[(.095,x,0,.044,.055),(.184,x,0,.037,.046),
          (.302,x,-.017,.056,.064),(.358,x,-.013,.057,.065),
          (.422,x,.003,.047,.051),(.473,x,.011,.053,.057),(.498,x,.007,.045,.047)])
    # Tailored side seams tuck into a strapped knee shield.
    shape(thigh,"ink",[(.482,x+s*.027,.058,.006,.005),(.601,x+s*.043,.063,.011,.008),
          (.702,x+s*.053,.073,.014,.009),(.816,x+s*.059,.071,.017,.011)])
    band(thigh,"ink",x,0,.595,.631,.078,.084)
    if s < 0:
        band(thigh,"ink",x,0,.665,.69,.087,.094)
        badge(thigh,"boot",x-.059,.645,.073,.034,.058,.026,.009)
        badge(thigh,"gold",x-.059,.659,.098,.023,.007,.004)
    band(thigh,"teal" if s == 1 else "cream",x,0,.601,.611,.079,.085)
    badge(leg,"boot",x,.427,.059,.041,.06,.016)
    badge(leg,"teal",x,.442,.076,.027,.008,.004)
    # Sculpted high-tops, stepped outsole and twin diagonal straps.
    for y, color, w, d in [(.027,"ink",.069,.137), (.048,"cream",.07,.138),
                             (.064,"boot",.067,.133)]:
        badge(foot,color,x,y,.044,w,.021,d)
    shape(foot,"ink",[(.061,x,.046,.066,.129),(.093,x,.046,.064,.126),
          (.124,x,.004,.056,.085),(.178,x,-.007,.057,.063),(.201,x,-.008,.062,.066)])
    band(foot,"teal",x,-.007,.179,.206,.063,.069)
    badge(foot,"gold",x,.178,.065,.021,.02,.008)
    for i in range(2):
        badge(foot,"cream",x,.113+.026*i,.115-.026*i,.038,.009,.008,s*.009)
    def sleeve(joint, color, *profile):
        shape(side+joint,color,[(a,0,z,w,w*.97) for a,w,z in profile],arm=s)
    sleeve("UpperArm","teal",(.122,.032,0),(.151,.078,0),(.215,.085,0),
           (.298,.071,0),(.344,.079,-.006),(.376,.061,.004),(.409,.075,0),(.446,.059,0))
    sleeve("UpperArm","cream",(.235,.083,0),(.259,.082,0))
    sleeve("UpperArm","ink",(.261,.081,0),(.273,.08,0))
    sleeve("LowerArm","boot",(.393,.058,0),(.433,.071,0),(.461,.064,0),
           (.484,.072,0),(.525,.049,0),(.592,.039,0),(.657,.033,0))
    sleeve("LowerArm","gold" if s == 1 else "teal",(.486,.074,0),(.509,.062,0))
    sleeve("LowerArm","ink",(.589,.048,0),(.645,.046,0))
    sleeve("LowerArm","jade",(.604,.049,0),(.615,.049,0))
    sleeve("Hand","ink",(.637,.03,0),(.686,.036,0),(.722,.031,0),(.733,.014,0))
    # Keep the old glove outline. Subdivide one straight section per digit
    # so every phalanx has its own weighted ring and a tip beyond the pivot.
    def finger(name, base, knuckle, tip):
        thumb = name == "Thumb"
        links = ("Metacarpal", "Proximal", "Distal") if thumb else ("Proximal", "Intermediate", "Distal")
        chain = [side+name+link for link in links]
        a, b = (knuckle, tip) if thumb else (base, knuckle)
        mid = tuple(x*.45+y*.55 for x, y in zip(a, b))
        profile = [base, knuckle, mid, tip] if thumb else [base, mid, knuckle, tip]
        parent = side+"Hand"
        for joint, (x, _, z) in zip(chain, profile):
            bone(joint, parent, s*x, 1.26, z)
            parent = joint
        shape(side+"Hand", "ink", [(x,0,z,w,w*.97) for x,w,z in profile],
              arm=s, ring_joints=[*chain, chain[-1]])

    for k, name in enumerate(("Little", "Ring", "Middle", "Index")):
        z = (k-1.5)*.015
        finger(name, (.712,.009,z), (.751-.006*abs(k-1),.008,z+.003),
               (.764-.008*abs(k-1),.001,z))
    finger("Thumb", (.67,.011,.023), (.696,.012,.041), (.726,.003,.044))


def eyes(side, sign):
    """Build the eyelid as curved ribbons over an almond-shaped sclera."""
    def arc(t):
        return (max(0, 4*t*(1-t)))**.79

    def lid(t):
        return 1.526 + .02*t + .026*arc(t)

    def lower(t):
        return 1.526 + .02*t - .027*arc(t)

    def strip(paint, bottom, top, depth, start=0, end=1):
        points, normals, joints, indices, uvs, weights = parts["", paint]
        for i in range(33):
            t = start + (end-start)*i/32
            x = sign*(.027+.111*t)
            # Seat the ribbons in the recess. Leave clearance at the corners
            # where the socket meets the bridge and the temple.
            z = .034+.191*(1-(x/.207)**2)**.5 + depth - .007*arc(t)
            for j in range(2):
                y = top(t) if j else bottom(t)
                points.append(portrait_point(x, y, z))
                normals.append((0, 0, 1))
                joints.append((ids["head"], 0, 0, 0))
                weights.append((1, 0, 0, 0))
                uvs.append((t, 1-j))
            if i:
                k = len(points)-4
                quad = [k,k+2,k+3, k,k+3,k+1]
                indices.extend(quad if sign > 0 else reversed(quad))
    strip("ivory", lower, lid, .006)
    strip("lash", lambda t: lid(t)-.002*arc(t), lambda t: lid(t)+.011*t+.003*arc(t), .018)
    strip("lash", lambda t: 1.546+.103*(t-1), lambda t: 1.557+.04*(t-1), .018, 1, 1.17)
    strip("lash", lower, lambda t: lower(t)+.003*t, .013, .55, 1)
    strip("lash", lambda t: lid(t)+.013, lambda t: lid(t)+.0145, .011, .21, .67)
    oval(side+"Eye", "iris", sign*.085, 1.537, .209, .026, .027, .007)


def flyaways():
    # Tapered flyaways at the hairline and two hooked tufts above the crown.
    for sign in (1,-1):
        for k in range(3):
            shape("head", "lilac" if k == 1 else "hair", [
                (1.252+.061*k, (.159+.046*k)*sign, .19-.029*k, .001, .001),
                (1.401+.027*k, (.204+.033*k)*sign, .162-.03*k, .011, .016),
                (1.588, (.187+.029*k)*sign, .169-.021*k, .019,.022),
                (1.72, .162*sign, .122, .014, .024)])
        for k in range(3):
            shape("head", "hair", [(1.348+k*.081, sign*(.308+.027*k), -.047,.001,.001),
                  (1.387+k*.072, sign*.249, -.071, .029,.031),
                  (1.534+k*.051, sign*.214, -.091, .048,.064),
                  (1.723, sign*.142, -.121,.032,.04)])
    shape("head","hair",[(1.804,.033,.009,.016,.01),(1.872,.08,-.038,.012,.009),
          (1.887,.128,-.09,.006,.007),(1.89,.159,-.15,.001,.001)])


def build_model():
    bone("ribbon", "head", *portrait_point(0, 1.48, -.21))
    bone("ribbonEnd", "ribbon", 0, 1.11, -.21)
    bone("ponytail", "head", *portrait_point(.206, 1.743, -.18))
    bone("ponytailEnd", "ponytail", *portrait_point(.347, .844, -.387))
    jacket()
    flyaways()
    oval("head", "hair", 0, 1.61, -.068, .241, .228, .214)
    shape("head", "face", [(1.364, 0, .115, .021, .028), (1.38, 0, .092, .068, .078),
                           (1.431, 0, .065, .144, .14), (1.487, 0, .04, .19, .185),
                           (1.565, 0, .032, .211, .191), (1.66, 0, .021, .205, .179),
                           (1.738, 0, .012, .145, .135), (1.783, 0, 0, .015, .025)])
    for side, s in sides:
        limbs(side, s)
        eyes(side, s)
        # Crescent side locks sweep back into a pair of gold-set drops.
        shape("head", "lilac", [(1.273, .181*s, .157, .002, .003),
              (1.398, .221*s, .167, .024, .03), (1.58, .202*s, .174, .034, .04),
              (1.746, .141*s, .105, .041, .049)])
        oval("head", "gold", .239*s, 1.512, .184, .008, .054, .008)
        shape("head", "jade", [(1.421, .239*s, .184, .001, .001),
              (1.453, .239*s, .184, .022, .019), (1.489, .239*s, .184, .001, .001)])
        # Layered locks fan out behind the ears and taper into the scarf.
        for k in range(4):
            shape("head", "lilac" if k == 2 else "hair",
                  [(1.18+.064*k, s*(.27+.026*k), -.17+.051*k, .001, .001),
                   (1.41, s*(.215+.016*k), -.123+.04*k, .055, .066),
                   (1.62, s*(.163+.019*k), -.105+.042*k, .079, .089),
                   (1.79, s*.125, -.075, .046, .078)])
        shape("head", "hair", [(1.21, s*.18, .141, .004, .004),
                               (1.46, s*.229, .1, .051, .081),
                               (1.67, s*.191, .091, .082, .103),
                               (1.78, s*.101, .06, .077, .076)])
        oval("head", "gold", s*.233, 1.586, .19, .033, .033, .022)
        oval("head", "boot", s*.233, 1.586, .202, .026, .026, .014)
        oval("head", "jade", s*.233, 1.586, .213, .017, .021, .008)
        # Split silk hair ties.
        for k in range(2):
            shape("head", "rose" if k == 0 else "gold",
                  [(1.686, s*.207, .019, .012, .014),
                   (1.754, s*(.247+.015*k), -.005, .037-.011*k, .044),
                   (1.839+.043*s-.061*k, s*(.28+.052*k), -.08, .002, .003)])
    # Separate the sweeping fringe into thick primary locks, then add
    # narrow contrasting wisps that follow each lock's outer contour.
    for i, (x, end, tip) in enumerate([(-.18,-.215,1.459),(-.145,-.177,1.556),
            (-.096,-.159,1.591),(-.049,-.092,1.581),(.002,-.033,1.526),
            (.052,.113,1.602),(.107,.172,1.581),(.155,.207,1.472)]):
        for streak in range(2 if i in (1,3,6) else 1):
            w = .15 if streak else 1.
            lift = .04 if streak else 0
            shift = .016 if streak else 0
            shape("head", "lilac" if streak or i == 2 else "hair",
                  [(tip+shift,end+shift,.244-1.45*end*end,.001,.002),
                   (1.628,(end+x)*.5+shift,.224-1.4*x*x+lift*.65,.037*w,.03*w),
                   (1.697,x+.017+shift,.185-1.32*x*x+lift*1.5,.064*w,.06*w),
                   (1.783,.65*x+.061,.094+lift*1.5,.061*w,.074*w),
                   (1.818,.21*x+.064,-.017,.027*w,.044*w)])
    # A swept cowlick and a long, loose side ponytail with lilac underlights.
    shape("head","hair",[(1.784,.073,0,.017,.02),(1.861,.046,-.015,.016,.014),
          (1.893,-.02,-.032,.011,.009),(1.901,-.108,-.049,.001,.002)])
    for k in range(6):
        a = k*2.4
        shape("ponytail","lilac" if k in (2,5) else "hair",
              [(.785+.082*k,.329+.13*cos(a),-.381+.105*sin(a),.002,.003),
               (1.139+.06*k,.393+.076*cos(a),-.314+.086*sin(a),.051,.055),
               (1.467,.369+.069*cos(a),-.298+.061*sin(a),.063,.066),
               (1.678,.311+.047*cos(a),-.216+.049*sin(a),.078,.074),
               (1.731,.21,-.185,.066,.059), (1.761,.16,-.155,.052,.047)])
    shape("ribbon", "rose", [(1.11, 0, -.21, .006, .01), (1.22, 0, -.19, .046, .021),
                             (1.49, 0, -.124, .041, .027)])


def export(clip, out=OUT):
    out = Path(out)
    data, views, accessors = bytearray(), [], []

    def pack(values, kind, fmt="f", bounds=False):
        data.extend(bytes(-len(data) % 4))
        start = len(data)
        for row in values:
            data.extend(struct.pack("<"+fmt*len(row), *row))
        views.append(dict(buffer=0, byteOffset=start, byteLength=len(data)-start))
        acc = dict(bufferView=len(views)-1, componentType=5126 if fmt == "f" else 5123,
                   count=len(values), type=kind)
        if bounds:
            acc.update(min=list(map(min, zip(*values))), max=list(map(max, zip(*values))))
        accessors.append(acc)
        return len(accessors)-1

    roots = [0]
    doc = dict(asset=dict(version="2.0", copyright="2026 Ariel, MIT", generator="Elnath"),
               scene=0, scenes=[dict(nodes=roots)], nodes=nodes, accessors=accessors, bufferViews=views)
    if clip:
        ext = "VRMC_vrm_animation"
        doc.update(extensionsUsed=[ext], extensions={ext: dict(specVersion="1.0", humanoid=humanoid)})
        samples = 32
        times = pack([(3.2*i/samples,) for i in range(samples+1)], "SCALAR", bounds=True)
        channels, samplers = [], []
        # Relaxed contrapposto. The hand and head lag behind each breath.
        # Rotation only, so the simulation keeps sole authority over travel.
        pose = [
            ("leftUpperArm", (0,0,1), -1.24,.03), ("rightUpperArm", (0,0,1), 1.34,-.025),
            ("leftLowerArm", (0,-1,0), .40,.045), ("rightLowerArm", (0,1,0), .17,-.026),
            ("leftHand", (0,0,1), -.22,.05), ("rightHand", (0,0,1), .105,-.036),
            ("leftUpperLeg", (0,0,1), .105,0), ("rightUpperLeg", (0,0,1), -.026,0),
            ("leftLowerLeg", (0,0,1), -.036,0), ("leftFoot", (0,1,0), .193,0),
            ("rightFoot", (0,1,0), -.082,0), ("spine", (0,0,1), -.044,.014),
            ("chest", (0,1,0), -.145,.045), ("neck", (1,0,0), .047,.027),
            ("head", (0,1,0), .154,-.065),
        ]
        for joint, axis, angle, sway in pose:
            phase = .65 if joint.endswith("Hand") or joint == "head" else 0.
            angles = [angle+sway*sin(2*pi*(i%samples)/samples+phase) for i in range(samples+1)]
            rotations = [tuple(c*sin(a/2) for c in axis) + (cos(a/2),) for a in angles]
            channels.append(dict(sampler=len(samplers), target=dict(node=ids[joint], path="rotation")))
            samplers.append(dict(input=times, output=pack(rotations, "VEC4")))
        doc["animations"] = [dict(name="Breeze", channels=channels, samplers=samplers)]
    else:
        build_model()
        # Append optional finger roles only to the model. The idle VRMA
        # retains its original skeleton and all original channel indices.
        model_bones = dict(humanoid["humanBones"])
        model_bones.update({key: dict(node=index) for key, index in ids.items()
                            if key.startswith(("left", "right"))})
        meta = dict(name="Aster", authors=["Elnath contributors"], version="1.5" if layered else "1.4",
                    licenseUrl="https://vrm.dev/licenses/1.0/", otherLicenseUrl="https://spdx.org/licenses/MIT.html",
                    avatarPermission="everyone", commercialUsage="corporation", allowRedistribution=True,
                    modification="allowModificationRedistribution", creditNotation="required",
                    allowExcessivelyViolentUsage=False, allowExcessivelySexualUsage=False,
                    allowPoliticalOrReligiousUsage=False, allowAntisocialOrHateUsage=False)
        springs = [dict(joints=[dict(node=ids[k], stiffness=stiffness, dragForce=.53)
                                for k in (root, root+"End")])
                   for root, stiffness in [("ribbon", 1.8), ("ponytail", 3.1)]]
        toon = "VRMC_materials_mtoon"
        doc.update(extensionsUsed=["VRMC_vrm", "VRMC_springBone", toon],
                   extensions=dict(VRMC_vrm=dict(specVersion="1.0", humanoid=dict(humanBones=model_bones), meta=meta,
                                                 lookAt=dict(type="bone", offsetFromHeadBone=[0, .11, .11])),
                                   VRMC_springBone=dict(specVersion="1.0", springs=springs)))
        inverse = [(1,0,0,0, 0,1,0,0, 0,0,1,0, -x,-y,-z,1) for x,y,z in origins]
        doc["skins"] = [dict(joints=list(range(len(nodes))), inverseBindMatrices=pack(inverse, "MAT4"))]
        roots.append(len(nodes))
        nodes.append(dict(name="Aster", mesh=0, skin=0))
        mats, primitives, images = [], [], []
        textures = {}
        for name in ("face", "shift", "iris", "hair", "gloss", "coat", "ring", "cloth"):
            png = (out.parent / "textures" / (name + ".png")).read_bytes()
            data.extend(bytes(-len(data) % 4))
            images.append(dict(name=name, mimeType="image/png", bufferView=len(views)))
            views.append(dict(buffer=0, byteOffset=len(data), byteLength=len(png)))
            data.extend(png)
            textures[name] = dict(index=len(textures))
        doc.update(images=images, textures=[dict(source=i) for i in range(len(images))])
        albedo = dict(face="face", iris="iris", hair="hair", lilac="hair",
                      teal="coat", cream="cloth", boot="cloth", rose="cloth", ink="cloth")
        for (layer, paint), (points, normals, joints, indices, uvs, weights) in parts.items():
            rgb = [(c/255)**2.2 for c in bytes.fromhex(palette[paint])]
            mtoon = dict(specVersion="1.0", shadeColorFactor=[v*.6 for v in rgb],
                         shadingToonyFactor=.95, outlineWidthMode="worldCoordinates",
                         outlineWidthFactor=.006 if paint not in ("iris", "gold", "jade") else .001,
                         outlineLightingMixFactor=0., outlineColorFactor=[.025, .012, .052])
            pbr = dict(baseColorFactor=rgb+[1], metallicFactor=0)
            if paint in albedo:
                pbr.update(baseColorTexture=textures[albedo[paint]])
                mtoon.update(shadeMultiplyTexture=textures[albedo[paint]])
            if paint == "face":
                mtoon.update(shadingShiftTexture=dict(**textures["shift"], scale=.84),
                             shadingShiftFactor=-.39, shadeColorFactor=[.98, .69, .74])
            if paint in ("hair", "lilac"):
                # Silk reads the mask, other viewers retain the original shade ramp.
                mtoon.update(shadingShiftTexture=dict(**textures["ring"], scale=0),
                             matcapTexture=textures["gloss"], matcapFactor=[.27, .19, .35],
                             rimLightingMixFactor=0., parametricRimColorFactor=[.14, .055, .15],
                             parametricRimFresnelPowerFactor=4.)
            mats.append(dict(name=f"{layer}.{paint}" if layer else paint, extensions={toon: mtoon},
                             pbrMetallicRoughness=pbr))
            attrs = dict(POSITION=pack(points, "VEC3", bounds=True), NORMAL=pack(normals, "VEC3"),
                         TEXCOORD_0=pack(uvs, "VEC2"), JOINTS_0=pack(joints, "VEC4", "H"), WEIGHTS_0=pack(weights, "VEC4"))
            primitives.append(dict(attributes=attrs, material=len(mats)-1,
                                   indices=pack([(i,) for i in indices], "SCALAR", "H")))
        doc.update(materials=mats, meshes=[dict(primitives=primitives)])
    doc["buffers"] = [dict(byteLength=len(data))]
    header = json.dumps(doc, separators=(",", ":")).encode()
    header += b" "*(-len(header)%4)
    data.extend(bytes(-len(data)%4))
    raw = struct.pack("<4sIII4s", b"glTF", 2, 28+len(header)+len(data), len(header), b"JSON")
    (out / ("traveler.vrma" if clip else "traveler-layered.vrm" if layered else "traveler.vrm")).write_bytes(
        raw + header + struct.pack("<I4s", len(data), b"BIN\0") + data)


def main(out=OUT):
    global layered, nodes, origins, ids
    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    nodes, origins, ids = deepcopy(BASE_SKELETON)
    parts.clear()
    export(True, out=out)
    for is_layered in (False, True):
        layered = is_layered
        nodes, origins, ids = deepcopy(BASE_SKELETON)
        parts.clear()
        export(False, out=out)


if __name__ == "__main__":
    main()
