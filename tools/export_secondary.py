"""Bake a welded, Y-up, translation-bind VRM's exported Option B masks."""
import argparse
import hashlib
import itertools
import json
import math
import os
from pathlib import Path
import struct
import sys
import tempfile

_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)
    try:
        import validate_props as vp
    finally:
        sys.path.remove(_TOOLS_DIR)
else:
    import validate_props as vp

# anchor, lateral/up/forward Hz, damping, inertia gain, gravity, travel mm
DEFAULTS = {
    "breast": ("chest", [5, 4, 5], .58, .65, .28, [12, 18, 14]),
    "glute": ("hips", [6, 5, 6], .68, .55, .22, [10, 14, 12]),
    "thigh_inner": ("UpperLeg", [7, 6, 7], .78, .40, .15, [9, 8, 7]),
    "thigh_outer": ("UpperLeg", [6, 6, 7], .70, .48, .18, [10, 9, 8]),
    "belly": ("spine", [5, 5, 4], .72, .50, .20, [9, 12, 14]),
}
NAMES = [k + s for k in DEFAULTS for s in ([""] if k == "belly" else [".L", ".R"])]
INDEX_COMPONENTS = {5121: ("B", 1), 5123: ("H", 2), 5125: ("I", 4)}
MAX_VERTICES = 250_000
MAX_BYTES = 32 << 20
# bind::regional reads no more than this.
MAX_MANIFEST_BYTES = 128 * 1024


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


def pack(points, masks, planes, welds=None):
    # The first welded vertex is the canonical source for every UV duplicate.
    # Parts share `welds`, so a seam between two parts can't tear.
    remap = {}
    welds = {} if welds is None else welds
    table = bytearray()
    for i, p in enumerate(points):
        require(all(math.isfinite(x) for x in p))
        weights = [row[i] for row in masks]
        require(all(math.isfinite(w) and 0.0 <= w <= 1.0 for w in weights))
        scale = max(1., sum(weights))
        entries = bytearray()
        for j, (w, (center, span)) in enumerate(zip(weights, planes, strict=True)):
            packed, = struct.unpack("<f", struct.pack("<f", w/scale))
            if packed > 0:
                u, v = [min(1., max(0., .5+.5*(p[k]-center[k])/span[k])) for k in range(2)]
                entries += struct.pack("<Ifff", j, packed, u, v)
        source = remap.setdefault(p, i)
        require(welds.setdefault(p, entries) == entries)
        table += struct.pack("<II", source, len(entries)//16) + entries
        require(len(table) <= MAX_BYTES)
    return table


def export(data):
    require(len(data) <= vp.MAX_FILE_BYTES)
    doc, blob = vp.split_glb(data)
    buffers = doc.get("buffers")
    require(blob is not None and isinstance(buffers, list) and len(buffers) == 1
            and isinstance(buffers[0], dict) and "uri" not in buffers[0])
    buf_len = buffers[0].get("byteLength")
    require(vp.is_count(buf_len) and buf_len > 0 and buf_len <= len(blob) <= buf_len + 3)
    blob = blob[:buf_len]

    def read(index, kind, component, width):
        accessors = doc["accessors"]
        views = doc["bufferViews"]
        require(vp.is_count(index) and index < len(accessors))
        acc = accessors[index]
        bv_idx = acc.get("bufferView")
        require(vp.is_count(bv_idx) and bv_idx < len(views))
        view = views[bv_idx]
        comp_size = vp.COMPONENTS[component][1]
        require(acc.get("type") == kind and acc.get("componentType") == component
                and acc.get("normalized", False) is False
                and "sparse" not in acc and view.get("buffer") == 0
                and view.get("byteStride", width) == width)
        start = view.get("byteOffset", 0)
        offset = acc.get("byteOffset", 0)
        view_len = view.get("byteLength")
        count = acc.get("count")
        require(all(vp.is_count(v) for v in (start, offset, view_len, count)))
        require(offset % comp_size == 0 and (start + offset) % comp_size == 0)
        size = count * width
        require(0 <= start <= start + view_len <= len(blob)
                and 0 <= offset < offset + size <= view_len)
        return blob[start + offset:start + offset + size]

    nodes = doc["nodes"]
    total = 0

    def load(node, index, primitive, semantics):
        nonlocal total
        require(primitive.get("mode", 4) == 4)
        attrs = primitive["attributes"]
        vertices = read(attrs["POSITION"], "VEC3", 5126, 12)
        idx_acc_id = primitive["indices"]
        require(vp.is_count(idx_acc_id) and idx_acc_id < len(doc["accessors"]))
        idx_ct = doc["accessors"][idx_acc_id].get("componentType")
        require(idx_ct in INDEX_COMPONENTS)
        idx_code, idx_width = INDEX_COMPONENTS[idx_ct]
        indices_raw = read(idx_acc_id, "SCALAR", idx_ct, idx_width)
        idx_count = len(indices_raw) // idx_width
        rows = [read(attrs[semantics[k]], "SCALAR", 5126, 4) for k in NAMES]
        # `read` returns views. Check every size before unpacking to Python
        # objects, since repeated mesh references cost the file almost nothing.
        total += len(vertices) // 12
        require(0 < total <= MAX_VERTICES and idx_count > 0 and idx_count % 3 == 0
                and all(len(row)*3 == len(vertices) for row in rows))
        points = list(struct.iter_unpack("<fff", vertices))
        idx_vals = [i for i, in struct.iter_unpack("<" + idx_code, indices_raw)]
        require(all(i < len(points) for i in idx_vals))
        # Match crates/elnath_client/src/secondary/bind.rs (reader.read_indices()?.into_u32()).
        index_bytes = indices_raw if idx_ct == 5125 else struct.pack(f"<{idx_count}I", *idx_vals)
        masks = [[w for w, in struct.iter_unpack("<f", row)] for row in rows]
        return dict(vertex_sha256=digest(vertices), index_sha256=digest(index_bytes), node=node,
                    mesh=nodes[node]["mesh"], primitive=index, skin=nodes[node]["skin"],
                    material=primitive["material"], vertices=len(points)), points, masks

    parts = [load(i, j, primitive, extra["softTissueMasks"]) for i, obj in enumerate(nodes)
             if "mesh" in obj and "skin" in obj
             for extra in [doc["meshes"][obj["mesh"]].get("extras", {})] if "softTissueMasks" in extra
             for j, primitive in enumerate(doc["meshes"][obj["mesh"]]["primitives"])]
    # The cages are fitted to the first part, so it must cover every region.
    # The other parts follow in file order.
    lead = next((i for i, (_, _, masks) in enumerate(parts) if all(map(any, masks))), None)
    require(lead is not None)
    parts.insert(0, parts.pop(lead))
    ref, points, masks = parts[0]
    require(all(part["skin"] == ref["skin"] for part, _, _ in parts))
    bones = doc["extensions"]["VRMC_vrm"]["humanoid"]["humanBones"]
    parents = {}
    for i, obj in enumerate(nodes):
        children = obj.get("children", [])
        require(isinstance(children, list))
        for c in children:
            require(type(c) is int and 0 <= c < len(nodes) and c not in parents)
            parents[c] = i
    cages = [cage(k, points, row, bones, nodes, parents) for k, row in zip(NAMES, masks)]
    require(all(c["anchor"] in doc["skins"][ref["skin"]]["joints"] for c, _, _ in cages))
    planes = [(center, span) for _, center, span in cages]
    welds = {}
    table = b"".join(pack(points, masks, planes, welds) for _, points, masks in parts)
    require(len(table) <= MAX_BYTES)
    manifest = dict(version=1, avatar_sha256=digest(data), **ref, bytes=len(table),
                    table_sha256=digest(table), regions=[c for c, _, _ in cages],
                    contact_pairs=[], corrective_deltas=[])
    if parts[1:]:
        manifest["extra_parts"] = [part for part, _, _ in parts[1:]]
    return manifest, table


def _write_temp(directory, name, payload):
    with tempfile.NamedTemporaryFile(
        mode="wb",
        dir=directory,
        prefix=f".{name}.",
        suffix=".tmp",
        delete=False,
    ) as handle:
        path = Path(handle.name)
        handle.write(payload)
        handle.flush()
        os.fsync(handle.fileno())
        return path


def save(avatar, manifest, table):
    # Check before touching either file, so a rejected export keeps the old pair.
    encoded = json.dumps(manifest, indent=2, allow_nan=False).encode("utf-8")
    if len(encoded) > MAX_MANIFEST_BYTES:
        raise ValueError(f"manifest is {len(encoded)} bytes, over the {MAX_MANIFEST_BYTES} byte limit")
    if "table_sha256" in manifest and manifest["table_sha256"] != digest(table):
        raise ValueError("manifest table_sha256 does not match table payload")
    bin_path = avatar.with_suffix(".secondary.bin")
    json_path = avatar.with_suffix(".secondary.json")
    if bin_path.is_symlink() or json_path.is_symlink():
        raise ValueError("refusing to overwrite symlink sidecar path")
    bin_path.parent.mkdir(parents=True, exist_ok=True)
    old_bin = bin_path.read_bytes() if bin_path.exists() else None
    bin_tmp = None
    json_tmp = None
    rollback_tmp = None
    try:
        bin_tmp = _write_temp(bin_path.parent, bin_path.name, table)
        json_tmp = _write_temp(json_path.parent, json_path.name, encoded)
        os.replace(bin_tmp, bin_path)
        bin_tmp = None
        try:
            os.replace(json_tmp, json_path)
            json_tmp = None
        except BaseException as replace_exc:
            rollback_exc = None
            if old_bin is None:
                try:
                    bin_path.unlink()
                except OSError as exc:
                    rollback_exc = exc
            else:
                try:
                    rollback_tmp = _write_temp(bin_path.parent, bin_path.name, old_bin)
                    os.replace(rollback_tmp, bin_path)
                    rollback_tmp = None
                except OSError as exc:
                    rollback_exc = exc
            if rollback_exc is not None:
                err_cls = OSError if isinstance(replace_exc, OSError) else RuntimeError
                raise err_cls(
                    f"Failed to replace {json_path.name} ({replace_exc}) and failed to roll back "
                    f"{bin_path.name} ({rollback_exc}); sidecar files may be mismatched"
                ) from replace_exc
            raise
    finally:
        for leftover in (bin_tmp, json_tmp, rollback_tmp):
            if leftover is not None:
                try:
                    leftover.unlink()
                except OSError:
                    pass


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("avatar", type=Path)
    parser.add_argument("--cloth", action="store_true", help="Fit the procedural panel set")
    args = parser.parse_args()
    manifest, binary = export(args.avatar.read_bytes())
    if args.cloth:
        manifest["cloth"] = True
    save(args.avatar, manifest, binary)
    bound = [manifest, *manifest.get("extra_parts", [])]
    print(len(manifest["regions"]), "regions,", len(bound), "parts,",
          sum(part["vertices"] for part in bound), "vertices,", len(binary), "bytes")
