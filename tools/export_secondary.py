"""Bake a welded, Y-up, translation-bind VRM's exported Option B masks."""
import argparse
import hashlib
import itertools
import json
import math
from pathlib import Path
import struct

# anchor, lateral/up/forward Hz, damping, inertia gain, gravity, travel mm
DEFAULTS = {
    "breast": ("chest", [5, 4, 5], .58, .65, .28, [12, 18, 14]),
    "glute": ("hips", [6, 5, 6], .68, .55, .22, [10, 14, 12]),
    "thigh_inner": ("UpperLeg", [7, 6, 7], .78, .40, .15, [9, 8, 7]),
    "thigh_outer": ("UpperLeg", [6, 6, 7], .70, .48, .18, [10, 9, 8]),
    "belly": ("spine", [5, 5, 4], .72, .50, .20, [9, 12, 14]),
}
NAMES = [k + s for k in DEFAULTS for s in ([""] if k == "belly" else [".L", ".R"])]
MAX_VERTICES = 250_000
MAX_BYTES = 32 << 20


def require(ok):
    if not ok:
        raise ValueError("unsupported or inconsistent regional mesh")


def digest(data):
    return hashlib.sha256(data).hexdigest()


def volume(points, tet):
    a, b, c, d = [points[i] for i in tet]
    u, v, w = [[q - p for p, q in zip(a, point)] for point in [b, c, d]]
    return sum(u[i] * (v[i-2]*w[i-1] - v[i-1]*w[i-2]) for i in range(3)) / 6


def cage(name, points, weights, bones, nodes, parents):
    anchor, hz, damping, gain, gravity, travel = DEFAULTS[name.split(".")[0]]
    if anchor == "UpperLeg":
        anchor = ("left" if name.endswith(".L") else "right") + anchor
    if anchor == "chest" and "upperChest" in bones:
        anchor = "upperChest"
    joint = cursor = bones[anchor]["node"]
    origin = [0.] * 3
    seen = set()
    while cursor is not None:
        require(cursor not in seen and 0 <= cursor < len(nodes))
        seen.add(cursor)
        node = nodes[cursor]
        require("matrix" not in node and node.get("rotation", [0, 0, 0, 1]) == [0, 0, 0, 1]
                and node.get("scale", [1]*3) == [1]*3)
        origin = [a+b for a, b in zip(origin, node.get("translation", [0]*3))]
        cursor = parents.get(cursor)
    mass = sum(weights)
    require(mass > 0)
    center = [sum(p[i]*w for p, w in zip(points, weights))/mass for i in range(3)]
    span = [max(.02, math.sqrt(sum((p[i]-center[i])**2*w for p, w in zip(points, weights))/mass))
            for i in range(2)]
    # Number both surfaces from medial to lateral. The signed width also
    # reverses u in the render remap. Reorient the reflected tets below.
    if name.endswith(".R"):
        span[0] *= -1
    sign = -1 if name.startswith("glute") else 1
    rest = [[center[0]-origin[0]+x*span[0], center[1]-origin[1]+y*span[1],
             center[2]-origin[2]+sign*z] for z, y, x in itertools.product(
                 [-.055, .012], [-1, 1], [-1, 1])]
    tets = []
    for a, b, _ in itertools.permutations((1, 2, 4)):
        ids = [0, a, a+b, 7]
        if volume(rest, ids) < 0:
            ids[1], ids[2] = ids[2], ids[1]
        tets.append(dict(ids=ids, volume=volume(rest, ids)))
    return dict(name=name, anchor=joint, hz=hz, damping=damping, gain=gain,
                gravity=gravity, travel_mm=travel, axes=[[1,0,0],[0,1,0],[0,0,1]],
                pinned=[0,1,2,3], surface=[4,5,6,7], points=rest, tets=tets), center, span


def pack(points, masks, planes):
    # The first welded vertex is the canonical source for every UV duplicate.
    remap = {}
    table = bytearray()
    for i, p in enumerate(points):
        require(all(math.isfinite(x) for x in p))
        weights = [row[i] for row in masks]
        require(all(0 <= w <= 1.00001 for w in weights))
        scale = max(1., sum(weights))
        entries = bytearray()
        for j, (w, (center, span)) in enumerate(zip(weights, planes, strict=True)):
            packed, = struct.unpack("<f", struct.pack("<f", w/scale))
            if packed > 0:
                u, v = [min(1., max(0., .5+.5*(p[k]-center[k])/span[k])) for k in range(2)]
                entries += struct.pack("<Ifff", j, packed, u, v)
        source, old = remap.setdefault(p, (i, entries))
        require(old == entries)
        table += struct.pack("<II", source, len(entries)//16) + entries
        require(len(table) <= MAX_BYTES)
    return table


def export(data):
    magic, version, size, length, kind = struct.unpack_from("<4sIIII", data)
    require((magic, version, size, kind) == (b"glTF", 2, len(data), 0x4e4f534a))
    doc = json.loads(data[20:20+length])
    n, kind = struct.unpack_from("<II", data, 20+length)
    blob = memoryview(data)[28+length:]
    require(kind == 0x004e4942 and n == len(blob) and len(doc["buffers"]) == 1
            and "uri" not in doc["buffers"][0])

    def read(index, kind, component, width):
        acc = doc["accessors"][index]
        view = doc["bufferViews"][acc["bufferView"]]
        require(acc["type"] == kind and acc["componentType"] == component
                and "sparse" not in acc and view["buffer"] == 0
                and view.get("byteStride", width) == width)
        start = view.get("byteOffset", 0)
        offset = acc.get("byteOffset", 0)
        size = acc["count"] * width
        require(0 <= start <= start+view["byteLength"] <= len(blob)
                and 0 <= offset < offset+size <= view["byteLength"])
        return blob[start+offset:start+offset+size]

    nodes = doc["nodes"]
    [(node, mesh, semantics)] = [
        (i, obj["mesh"], extra["softTissueMasks"]) for i, obj in enumerate(nodes)
        if "mesh" in obj and "skin" in obj
        for extra in [doc["meshes"][obj["mesh"]].get("extras", {})] if "softTissueMasks" in extra]
    [primitive] = doc["meshes"][mesh]["primitives"]
    require(primitive.get("mode", 4) == 4)
    attrs = primitive["attributes"]
    vertices = read(attrs["POSITION"], "VEC3", 5126, 12)
    indices = read(primitive["indices"], "SCALAR", 5125, 4)
    require(0 < len(vertices) <= MAX_VERTICES*12 and len(indices) % 12 == 0)
    points = list(struct.iter_unpack("<fff", vertices))
    require(all(i < len(points) for i, in struct.iter_unpack("<I", indices)))
    masks = [[w for w, in struct.iter_unpack("<f", read(attrs[semantics[k]], "SCALAR", 5126, 4))]
             for k in NAMES]
    require(all(len(row) == len(points) for row in masks))
    bones = doc["extensions"]["VRMC_vrm"]["humanoid"]["humanBones"]
    parents = {c:i for i, obj in enumerate(nodes) for c in obj.get("children", [])}
    cages = [cage(k, points, row, bones, nodes, parents) for k, row in zip(NAMES, masks)]
    skin = nodes[node]["skin"]
    require(all(c["anchor"] in doc["skins"][skin]["joints"] for c, _, _ in cages))
    table = pack(points, masks, [(center, span) for _, center, span in cages])
    return dict(version=1, avatar_sha256=digest(data), vertex_sha256=digest(vertices),
                index_sha256=digest(indices), node=node, mesh=mesh, primitive=0, skin=skin,
                material=primitive["material"], vertices=len(points), bytes=len(table),
                table_sha256=digest(table), regions=[c for c, _, _ in cages],
                contact_pairs=[], corrective_deltas=[]), table


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("avatar", type=Path)
    parser.add_argument("--cloth", action="store_true", help="Fit the procedural panel set")
    args = parser.parse_args()
    manifest, binary = export(args.avatar.read_bytes())
    if args.cloth:
        manifest["cloth"] = True
    encoded = json.dumps(manifest, indent=2, allow_nan=False)
    args.avatar.with_suffix(".secondary.bin").write_bytes(binary)
    args.avatar.with_suffix(".secondary.json").write_text(encoded, encoding="utf-8")
    print(len(manifest["regions"]), "regions,", manifest["vertices"], "vertices,", len(binary), "bytes")
