"""Original Elnath traveler and idle motion. Source and both GLBs are MIT (see LICENSE)."""
from collections import defaultdict
from math import cos, sin, pi, hypot
from pathlib import Path
import json
import struct

OUT = Path(__file__).resolve().parents[1] / "assets/avatars"
OUT.mkdir(parents=True, exist_ok=True)
nodes, origins, ids = [], [], {}
sides = [("left", 1), ("right", -1)]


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
    bone(side+"Eye", "head", s*.082, 1.535, .159)
    bone(side+"UpperArm", "chest", s*.165, 1.26)
    bone(side+"LowerArm", side+"UpperArm", s*.426, 1.26)
    bone(side+"Hand", side+"LowerArm", s*.658, 1.26)
    bone(side+"UpperLeg", "hips", s*.092, .826)
    bone(side+"LowerLeg", side+"UpperLeg", s*.092, .47)
    bone(side+"Foot", side+"LowerLeg", s*.092, .096)

humanoid = dict(humanBones={k: dict(node=v) for k, v in ids.items()})
palette = dict(ink="241d45", hair="524683", lilac="9689dc", skin="ffdbbf", rose="fa6376",
               teal="118d91", gold="ffc250", cream="fff7de", jade="43e3d6", boot="472f53")
palette.update(face="ffffff", iris="ffffff", ivory="fff7de")
parts = defaultdict(lambda: ([], [], [], [], []))


def shape(joint, paint, rings, arm=0, n=16):
    """Sweep ellipse sections from bottom to top, or shoulder to cuff."""
    points, normals, joints, indices, uvs = parts[paint]
    start = len(points)
    for i, (y, x, z, w, d) in enumerate(rings):
        lo, hi = rings[max(i-1, 0)], rings[min(i+1, len(rings)-1)]
        # Duplicate the hidden seam so the final triangle never interpolates
        # across the entire painted sheet.
        for j in range(n+1):
            a = 2*pi*j/n - pi
            u, v = sin(a), cos(a)
            dx, dy, dz, dw, dd = [hi[k]-lo[k] for k in (1, 0, 2, 3, 4)]
            nx, nz = u*d, v*w
            ny = -(nx*(dx+u*dw)+nz*(dz+v*dd))/dy if dy else 0
            length = hypot(nx, ny, nz)
            p = x+w*u, y, z+d*v
            normal = nx/length, ny/length, nz/length
            if arm:
                p = arm*y, 1.26-arm*p[0], p[2]
                normal = arm*normal[1], -arm*normal[0], normal[2]
            points.append(p)
            normals.append(normal)
            joints.append((ids[joint], 0, 0, 0))
            height = (y-rings[0][0])/(rings[-1][0]-rings[0][0])
            if paint == "iris":
                uvs.append((.5 + (p[0]-x)/.072, 1-height))
            else:
                uvs.append((j/n, 1-height))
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


def build_model():
    bone("ribbon", "head", 0, 1.48, -.21)
    bone("ribbonEnd", "ribbon", 0, 1.11, -.29)
    robe("hips", "teal", (.54, .323, .23), (.65, .29, .21), (.91, .16, .119))
    robe("hips", "cream", (.5, .329, .237), (.55, .326, .238))
    robe("hips", "gold", (.565, .323, .233), (.585, .316, .23))
    robe("spine", "cream", (.87, .17, .13), (1.03, .14, .113),
         (1.2, .18, .131), (1.27, .185, .105), (1.32, .065, .06))
    robe("spine", "boot", (.896, .175, .135), (.96, .161, .126))
    oval("spine", "gold", 0, .93, .132, .039, .042, .012)
    robe("chest", "teal", (1.115, .237, .164), (1.28, .21, .14), (1.35, .08, .07))
    robe("chest", "gold", (1.106, .239, .166), (1.13, .24, .167))
    oval("neck", "rose", 0, 1.33, 0, .193, .067, .161)
    oval("chest", "gold", 0, 1.242, .152, .047, .061, .02)
    oval("chest", "jade", 0, 1.242, .166, .029, .043, .014)
    oval("head", "hair", 0, 1.56, -.056, .258, .264, .23)
    shape("head", "face", [(1.36, 0, .082, .018, .012), (1.41, 0, .06, .134, .131),
                           (1.505, 0, .032, .208, .192), (1.63, 0, .03, .216, .187),
                           (1.733, 0, .02, .16, .145), (1.77, 0, 0, .041, .045)], n=32)
    oval("head", "rose", 0, 1.444, .204, .019, .003, .004)
    for side, s in sides:
        leg, foot = side+"LowerLeg", side+"Foot"
        x = s*.092
        oval(side+"UpperLeg", "ink", x, .65, 0, .078, .233, .078)
        oval(leg, "ink", x, .386, 0, .066, .163, .07)
        oval(foot, "boot", x, .078, .046, .087, .078, .151)
        oval(foot, "ink", x, .036, .046, .089, .035, .153)
        for color, bottom, top in [("boot", .069, .335), ("gold", .303, .33)]:
            shape(leg, color, [(bottom, x, 0, .076, .08), (top, x, 0, .087, .093)])
        for joint, color, begin, end, w, d in [
            ("UpperArm", "teal", .112, .44, .087, .073),
            ("LowerArm", "cream", .413, .665, .074, .102),
            ("LowerArm", "gold", .626, .655, .101, .104),
            ("Hand", "skin", .636, .771, .055, .023),
        ]:
            shape(side+joint, color, [(begin, 0, 0, w, w), (end, 0, 0, d, d),
                                      (end+.002, 0, 0, .001, .001)], arm=s)
        eye = side+"Eye"
        x = .088*s
        oval("head", "ink", x, 1.538, .197, .058, .053, .019)
        oval("head", "ivory", x, 1.531, .202, .055, .046, .019)
        oval(eye, "iris", x, 1.535, .217, .036, .043, .01)
        shape("head", "ink", [(1.55, .128*s, .2, .012, .005),
                              (1.57, .132*s, .196, .019, .004),
                              (1.583, .16*s, .19, .001, .001)])
        # Layered locks fan out behind the ears and taper into the scarf.
        for k in range(4):
            shape("head", "lilac" if k == 2 else "hair",
                  [(1.18+.064*k, s*(.27+.026*k), -.17+.051*k, .001, .001),
                   (1.41, s*(.215+.016*k), -.123+.04*k, .055, .066),
                   (1.62, s*(.163+.019*k), -.105+.042*k, .079, .089),
                   (1.79, s*.125, -.075, .046, .078)])
        # Two pointed scarf tails and a folded tabard over the skirt.
        shape("chest", "rose", [(.76, s*.345, -.17, .004, .007),
                               (1.04, s*.231, -.145, .073, .028),
                               (1.32, s*.10, -.1, .062, .03)])
        shape("hips", "boot", [(.58, s*.212, .176, .005, .01),
                              (.69, s*.16, .157, .075, .026),
                              (.92, s*.10, .086, .05, .027)])
        oval("hips", "gold", s*.175, .68, .186, .016, .024, .007)
        shape("head", "hair", [(1.21, s*.18, .141, .004, .004),
                               (1.46, s*.229, .1, .051, .081),
                               (1.67, s*.191, .091, .082, .103),
                               (1.78, s*.101, .06, .077, .076)])
        oval("head", "gold", s*.233, 1.586, .19, .033, .033, .022)
        shape("head", "rose", [(1.67, s*.214, .04, .005, .009),
                               (1.79, s*.26, .007, .073, .059),
                               (1.895, s*.309, -.03, .005, .008)])
        oval("head", "gold", s*.241, 1.741, .081, .025, .033, .026)
    for i in range(-3, 4):
        x = i*.059
        shape("head", "hair" if i%3 else "lilac",
              [(1.57+.022*(i%3), x-.035, .242-x*x, .002, .003),
               (1.68, x, .185-x*x, .067, .064),
               (1.76, x*.82, .126, .062, .075),
               (1.819, x*.37, .013, .037, .051)])
    shape("ribbon", "rose", [(1.11, 0, -.29, .006, .01), (1.22, 0, -.28, .074, .021),
                             (1.49, 0, -.21, .051, .032)])


def export(clip):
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
        times = pack([(0,), (1.6,), (3.2,)], "SCALAR", bounds=True)
        channels, samplers = [], []
        for joint, angle, sway in [("leftUpperArm", -1.31, .04), ("rightUpperArm", 1.31, -.04),
                                   ("head", -.042, .079), ("chest", .012, -.024)]:
            rotations = [(0, 0, sin(a/2), cos(a/2)) for a in (angle, angle+sway, angle)]
            channels.append(dict(sampler=len(samplers), target=dict(node=ids[joint], path="rotation")))
            samplers.append(dict(input=times, output=pack(rotations, "VEC4")))
        doc["animations"] = [dict(name="Breeze", channels=channels, samplers=samplers)]
    else:
        build_model()
        meta = dict(name="Aster", authors=["Elnath contributors"], version="1.1",
                    licenseUrl="https://vrm.dev/licenses/1.0/", otherLicenseUrl="https://spdx.org/licenses/MIT.html",
                    avatarPermission="everyone", commercialUsage="corporation", allowRedistribution=True,
                    modification="allowModificationRedistribution", creditNotation="required")
        spring = dict(joints=[dict(node=ids[k], stiffness=1.8) for k in ("ribbon", "ribbonEnd")])
        toon = "VRMC_materials_mtoon"
        doc.update(extensionsUsed=["VRMC_vrm", "VRMC_springBone", toon],
                   extensions=dict(VRMC_vrm=dict(specVersion="1.0", humanoid=humanoid, meta=meta,
                                                 lookAt=dict(type="bone", offsetFromHeadBone=[0, .125, .16])),
                                   VRMC_springBone=dict(specVersion="1.0", springs=[spring])))
        inverse = [(1,0,0,0, 0,1,0,0, 0,0,1,0, -x,-y,-z,1) for x,y,z in origins]
        doc["skins"] = [dict(joints=list(range(len(nodes))), inverseBindMatrices=pack(inverse, "MAT4"))]
        roots.append(len(nodes))
        nodes.append(dict(name="Aster", mesh=0, skin=0))
        mats, primitives, images = [], [], []
        textures = {}
        for name in ("face", "shift", "iris", "hair", "gloss", "coat"):
            png = (OUT.parent / "textures" / (name + ".png")).read_bytes()
            data.extend(bytes(-len(data) % 4))
            images.append(dict(name=name, mimeType="image/png", bufferView=len(views)))
            views.append(dict(buffer=0, byteOffset=len(data), byteLength=len(png)))
            data.extend(png)
            textures[name] = dict(index=len(textures))
        doc.update(images=images, textures=[dict(source=i) for i in range(len(images))])
        albedo = dict(face="face", iris="iris", hair="hair", lilac="hair",
                      teal="coat", cream="hair", boot="hair", rose="hair", ink="hair")
        for paint, (points, normals, joints, indices, uvs) in parts.items():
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
                mtoon.update(matcapTexture=textures["gloss"], matcapFactor=[.27, .19, .35],
                             rimLightingMixFactor=0., parametricRimColorFactor=[.14, .055, .15],
                             parametricRimFresnelPowerFactor=4.)
            mats.append(dict(name=paint, extensions={toon: mtoon},
                             pbrMetallicRoughness=pbr))
            attrs = dict(POSITION=pack(points, "VEC3", bounds=True), NORMAL=pack(normals, "VEC3"),
                         TEXCOORD_0=pack(uvs, "VEC2"), JOINTS_0=pack(joints, "VEC4", "H"), WEIGHTS_0=pack([(1,0,0,0)]*len(points), "VEC4"))
            primitives.append(dict(attributes=attrs, material=len(mats)-1,
                                   indices=pack([(i,) for i in indices], "SCALAR", "H")))
        doc.update(materials=mats, meshes=[dict(primitives=primitives)])
    doc["buffers"] = [dict(byteLength=len(data))]
    header = json.dumps(doc, separators=(",", ":")).encode()
    header += b" "*(-len(header)%4)
    data.extend(bytes(-len(data)%4))
    raw = struct.pack("<4sIII4s", b"glTF", 2, 28+len(header)+len(data), len(header), b"JSON")
    (OUT / ("traveler.vrma" if clip else "traveler.vrm")).write_bytes(
        raw + header + struct.pack("<I4s", len(data), b"BIN\0") + data)


export(True)
export(False)
