#!/usr/bin/env python3
"""Inspect GLB and VRM meshes, and optionally run gltfpack on a copy.

    python -I -B tools/optimize_meshes.py assets/avatars/yura.vrm           # report
    python -I -B tools/optimize_meshes.py --check assets/avatars/*.vrm      # exit 1 on faults
    python -I -B tools/optimize_meshes.py --optimize in.vrm --output out.vrm

Input files are never written. `--optimize` needs an installed gltfpack, refuses
to replace a file, and keeps the result only if skins, morph targets, VRM data
and every `_SOFT_*` mask came through. Standard library only.
"""

import argparse
from array import array
import base64
from collections import Counter
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
from tempfile import TemporaryDirectory
from urllib.parse import unquote_to_bytes

_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)
    try:
        from _win_which import resolve_non_cwd_binary
        from validate_props import (
            AVATAR_TRIANGLE_BUDGETS,
            BOUND_TOLERANCE,
            COMPONENTS,
            DEFAULT_AVATAR_BUDGET_TIER,
            MAX_FILE_BYTES,
            check_file,
            evaluate_avatar_budget,
            format_budget_line,
            is_count,
            is_number,
            split_glb,
        )
    finally:
        sys.path.remove(_TOOLS_DIR)
else:
    from _win_which import resolve_non_cwd_binary
    from validate_props import (
        AVATAR_TRIANGLE_BUDGETS,
        BOUND_TOLERANCE,
        COMPONENTS,
        DEFAULT_AVATAR_BUDGET_TIER,
        MAX_FILE_BYTES,
        check_file,
        evaluate_avatar_budget,
        format_budget_line,
        is_count,
        is_number,
        split_glb,
    )

# Matches the cache behind the ratios that crates/elnath_client/src/mesh_lod.rs prints.
CACHE_VERTICES = 16
TIMEOUT_SECONDS = 600
TRIANGLES, TRIANGLE_STRIP, TRIANGLE_FAN = 4, 5, 6
GLB_JSON, GLB_BIN = 0x4E4F534A, 0x004E4942
INDEX_CODES = {5121: "B", 5123: "H", 5125: "I"}
ATTRIBUTE_CODES = {key: info[0] for key, info in COMPONENTS.items()}
WIDTHS = {"SCALAR": 1, "VEC2": 2, "VEC3": 3, "VEC4": 4, "MAT2": 4, "MAT3": 9, "MAT4": 16}
FLOAT = 5126
NODE_DEFAULTS = {
    "translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1],
    "matrix": [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1], "children": [],
}
# The masks that crates/elnath_client/src/secondary/soft_tissue.rs loads.
SOFT_MASKS = frozenset(
    ["_SOFT_BELLY"]
    + [f"_SOFT_{part}_{side}" for part in ("BREAST", "GLUTE", "THIGH_INNER", "THIGH_OUTER")
       for side in "LR"])
# Keep names, materials, extras and unused attributes, and do not quantize.
GLTFPACK_FLAGS = ("-noq", "-kn", "-km", "-ke", "-kv")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def load(path, max_bytes=MAX_FILE_BYTES):
    """Returns the JSON and binary chunks of a GLB container."""
    with Path(path).open("rb") as handle:
        data = handle.read(max_bytes + 1)
    require(len(data) <= max_bytes, f"file exceeds {max_bytes} bytes")
    doc, binary = split_glb(data)
    return doc, (binary if binary is not None else memoryview(b""))


def accessor_at(doc, index):
    accessors = doc["accessors"]
    require(is_count(index) and index < len(accessors), f"accessor {index} is out of bounds")
    return accessors[index]


def _read_view_bytes(doc, blob, source, count, elem_size, comp_size, label, *, sparse=False):
    bv_index = source.get("bufferView")
    views = doc["bufferViews"]
    require(is_count(bv_index) and bv_index < len(views), f"{label} has an invalid bufferView")
    view = views[bv_index]
    if sparse:
        require("byteStride" not in view and "target" not in view,
                f"{label} requires a tightly packed bufferView without a target")
    require(type(view.get("buffer")) is int and view.get("buffer") == 0
            and doc.get("buffers") and "uri" not in doc["buffers"][0],
            f"{label} is outside the file")
    stride = view.get("byteStride", elem_size)
    view_offset = view.get("byteOffset", 0)
    acc_offset = source.get("byteOffset", 0)
    view_length = view["byteLength"]
    buf_length = doc["buffers"][0].get("byteLength")
    require(
        all(is_count(v) for v in (count, view_offset, acc_offset, view_length, stride, buf_length))
        and stride >= elem_size,
        f"{label} is out of bounds",
    )
    require(
        acc_offset % comp_size == 0 and (view_offset + acc_offset) % comp_size == 0,
        f"{label} is not aligned to {comp_size} bytes",
    )
    start = view_offset + acc_offset
    end = start + (stride * (count - 1) + elem_size if count else 0)
    limit = view_offset + view_length
    require(end <= min(limit, buf_length, len(blob)), f"{label} is out of bounds")
    return (blob[start:end] if stride == elem_size
            else b"".join(blob[at:at + elem_size] for at in range(start, end, stride)))


def values(doc, blob, index, codes, width):
    """Reads one accessor, dense, interleaved, implicit-zero, or sparse."""
    accessor = accessor_at(doc, index)
    comp_type = accessor.get("componentType")
    code = codes.get(comp_type)
    require(code and WIDTHS.get(accessor.get("type")) == width, f"accessor {index} has the wrong type")
    count = accessor.get("count")
    require(is_count(count), f"accessor {index} is out of bounds")
    comp_size = COMPONENTS[comp_type][1]
    elem_size = comp_size * width
    if "bufferView" in accessor:
        raw = _read_view_bytes(doc, blob, accessor, count, elem_size, comp_size, f"accessor {index}")
    else:
        acc_offset = accessor.get("byteOffset", 0)
        require(type(acc_offset) is int and acc_offset == 0,
                f"accessor {index} has an offset without a bufferView")
        require(count * elem_size <= MAX_FILE_BYTES,
                f"accessor {index} exceeds expanded byte limit")
        raw = bytearray(count * elem_size)
    if "sparse" in accessor:
        sparse = accessor["sparse"]
        require(isinstance(sparse, dict), f"accessor {index} has invalid sparse data")
        sparse_count = sparse.get("count")
        require(is_count(sparse_count) and 0 < sparse_count <= count,
                f"accessor {index} has invalid sparse count")
        s_indices = sparse.get("indices")
        s_values = sparse.get("values")
        require(isinstance(s_indices, dict) and isinstance(s_values, dict),
                f"accessor {index} sparse requires indices and values")
        idx_ct = s_indices.get("componentType")
        idx_code = INDEX_CODES.get(idx_ct)
        require(idx_code is not None, f"accessor {index} sparse indices have invalid componentType")
        idx_size = COMPONENTS[idx_ct][1]
        idx_raw = _read_view_bytes(
            doc, blob, s_indices, sparse_count, idx_size, idx_size,
            f"accessor {index} sparse indices", sparse=True,
        )
        val_raw = _read_view_bytes(
            doc, blob, s_values, sparse_count, elem_size, comp_size,
            f"accessor {index} sparse values", sparse=True,
        )
        require(count * elem_size <= MAX_FILE_BYTES,
                f"accessor {index} exceeds expanded byte limit")
        packed = raw if isinstance(raw, bytearray) else bytearray(raw)
        previous = -1
        for i, (slot,) in enumerate(struct.iter_unpack("<" + idx_code, idx_raw)):
            require(previous < slot < count, f"accessor {index} sparse indices must strictly increase")
            packed[slot * elem_size:(slot + 1) * elem_size] = val_raw[i * elem_size:(i + 1) * elem_size]
            previous = slot
        raw = packed
    out = array(code)
    out.frombytes(raw)
    if sys.byteorder == "big":
        out.byteswap()
    return out


def bounds_fault(doc, blob, index):
    """What is wrong with the bounds that glTF requires on positions and key times."""
    row = accessor_at(doc, index)
    width = WIDTHS.get(row.get("type"))
    bounds = row.get("min"), row.get("max")
    if not all(isinstance(bound, list) and len(bound) == width and all(map(is_number, bound))
               for bound in bounds):
        return "has no valid min and max"
    data = values(doc, blob, index, ATTRIBUTE_CODES, width)
    for bound, pick in zip(bounds, (min, max)):
        for axis in range(width if data else 0):
            actual = pick(data[axis::width])
            if not abs(actual - bound[axis]) <= BOUND_TOLERANCE * max(1, abs(actual)):
                return "has min and max that do not match its data"
    return None


def misses(indices, size=CACHE_VERTICES):
    """Vertices shaded with a first-in-first-out cache."""
    stamp = {}
    clock = 0
    for vertex in indices:
        if clock - stamp.get(vertex, -size - 1) > size:
            stamp[vertex] = clock
            clock += 1
    return clock


def primitive(doc, blob, part, faults):
    """Measures one primitive and appends what is wrong with it to `faults`."""
    attributes = part["attributes"]
    count = accessor_at(doc, attributes["POSITION"])["count"]
    require(is_count(count), "POSITION has an invalid vertex count")
    joints_sets, weights_sets = set(), set()
    for name, index in attributes.items():
        attr_count = accessor_at(doc, index)["count"]
        if attr_count != count:
            faults.append(f"{name} has {attr_count} of {count} vertices")
        prefix, sep, suffix = name.partition("_")
        if sep == "_" and suffix.isascii() and suffix.isdigit():
            if prefix == "JOINTS":
                joints_sets.add(suffix)
            elif prefix == "WEIGHTS":
                weights_sets.add(suffix)
    targets = part.get("targets", [])
    for i, target in enumerate(targets):
        if any(accessor_at(doc, index)["count"] != count for index in target.values()):
            faults.append(f"morph target {i} does not match {count} vertices")
    for label, group in [("", attributes), *((f"morph target {i} ", t) for i, t in enumerate(targets))]:
        fault = bounds_fault(doc, blob, group["POSITION"]) if "POSITION" in group else None
        if fault:
            faults.append(f"{label}POSITION {fault}")
    if joints_sets != weights_sets:
        faults.append("joints and weights are not paired")
    masks = {name for name in attributes if name.startswith("_SOFT_")}
    if masks and masks != SOFT_MASKS:
        faults.append(f"soft masks differ: {', '.join(sorted(masks ^ SOFT_MASKS))}")
    for name in sorted(masks):
        mask = values(doc, blob, attributes[name], {FLOAT: "f"}, 1)
        if not all(math.isfinite(x) and 0 <= x <= 1 for x in mask):
            faults.append(f"{name} leaves 0..1")
    row = dict(vertices=count, triangles=0, shaded=0, used=0, targets=len(targets),
               soft=len(masks), skinned="JOINTS_0" in attributes)
    mode = part.get("mode", TRIANGLES)
    if mode not in (TRIANGLES, TRIANGLE_STRIP, TRIANGLE_FAN):
        return row
    indices = (values(doc, blob, part["indices"], INDEX_CODES, 1)
               if "indices" in part else range(count))
    if mode == TRIANGLES and len(indices) % 3:
        faults.append(f"{len(indices)} indices do not form triangles")
    if len(indices) and max(indices) >= count:
        faults.append(f"index {max(indices)} is past {count} vertices")
    # The same count as tools/validate_props.py.
    triangles = len(indices) // 3 if mode == TRIANGLES else max(0, len(indices) - 2)
    row.update(triangles=triangles, shaded=misses(indices), used=len(set(indices)))
    return row


def ratio(top, bottom):
    return round(top / bottom, 3) if bottom else None


def is_vrm(path):
    return Path(path).suffix.lower() == ".vrm"


def enforce_budget(report):
    """Turns the avatar budget verdict of `report` into a fault or a warning."""
    budget = report["avatar_budget"]
    text = f"avatar triangle budget ({budget['tier']}): {budget['message']}"
    if budget["status"] == "fail":
        report["faults"].append(text)
    elif budget["status"] == "warn":
        report["budget_warnings"].append(text)


def inspect(path, avatar_tier=DEFAULT_AVATAR_BUDGET_TIER, enforce_avatar_budget=False,
            is_avatar=False):
    """Measures one file. `is_avatar` marks a VRM that lost its suffix."""
    doc, blob = load(path)
    faults, rows = [], []
    for m, mesh in enumerate(doc.get("meshes", [])):
        for p, part in enumerate(mesh["primitives"]):
            found = []
            rows.append(primitive(doc, blob, part, found))
            faults += [f"mesh {m} primitive {p}: {fault}" for fault in found]
    for a, animation in enumerate(doc.get("animations", [])):
        for s, sampler in enumerate(animation["samplers"]):
            fault = bounds_fault(doc, blob, sampler["input"])
            if fault:
                faults.append(f"animation {a} sampler {s}: input {fault}")
    total = {key: sum(row[key] for row in rows)
             for key in ("vertices", "triangles", "shaded", "used")}
    extensions = sorted(doc.get("extensionsUsed", []))
    ext_required = doc.get("extensionsRequired", [])
    doc_extensions = doc.get("extensions")
    has_vrm_ext = isinstance(doc_extensions, dict) and "VRMC_vrm" in doc_extensions
    has_vrm_req = isinstance(ext_required, list) and "VRMC_vrm" in ext_required
    is_avatar = is_avatar or is_vrm(path) or "VRMC_vrm" in extensions or has_vrm_req or has_vrm_ext
    budget = evaluate_avatar_budget(total["triangles"], tier=avatar_tier, is_avatar=is_avatar)
    report = dict(
        file=str(path),
        primitives=len(rows),
        triangles=total["triangles"],
        vertices=total["vertices"],
        unused_vertices=total["vertices"] - total["used"],
        acmr=ratio(total["shaded"], total["triangles"]),
        atvr=ratio(total["shaded"], total["used"]),
        skins=len(doc.get("skins", [])),
        skinned_primitives=sum(row["skinned"] for row in rows),
        morph_primitives=sum(row["targets"] > 0 for row in rows),
        soft_primitives=sum(row["soft"] > 0 for row in rows),
        extensions=extensions,
        faults=faults,
        budget_warnings=[],
        avatar_budget=budget,
    )
    if enforce_avatar_budget:
        enforce_budget(report)
    return report


def find_binary(spec):
    """An installed executable. A bare name never resolves to the current folder."""
    return resolve_non_cwd_binary(spec)


def oriented_triangles(vertices, mode):
    """Cyclic rotations preserve winding. Reversal and duplicate faces matter."""
    if mode == TRIANGLES:
        require(len(vertices) % 3 == 0, "broken triangle list")
        yield from zip(*[iter(vertices)] * 3)
    else:
        for i in range(2, len(vertices)):
            a = vertices[0 if mode == TRIANGLE_FAN else i - 2]
            b, c = vertices[i - 1], vertices[i]
            yield (b, a, c) if mode == TRIANGLE_STRIP and i % 2 else (a, b, c)


def normalized_flag(row, name):
    """The accessor flag, or an error for `0` and `1`, which Python calls booleans."""
    flag = row.get("normalized", False)
    require(type(flag) is bool, f"{name} has a normalized flag that is not a boolean")
    return flag


def geometry(doc, blob, part):
    """Compare whole vertices, including unused ones, independent of storage order.

    The schema fixes the byte boundaries and meaning of each column. Each
    triangle then names three complete records instead of local vertex IDs.
    """
    attributes = part["attributes"]
    count = accessor_at(doc, attributes["POSITION"])["count"]
    schema, columns = [], []
    for slot, group in enumerate([attributes, *part.get("targets", [])]):
        for name, index in sorted(group.items()):
            row = accessor_at(doc, index)
            kind = row["type"]
            require(kind in ("SCALAR", "VEC2", "VEC3", "VEC4") and row["count"] == count,
                    f"broken vertex column {name}")
            width = WIDTHS[kind]
            data = values(doc, blob, index, ATTRIBUTE_CODES, width)
            schema.append((slot, name, kind, row["componentType"], normalized_flag(row, name)))
            columns.append(struct.iter_unpack(f"{width * data.itemsize}s", data))
    records = [b"".join(chunk for chunk, in row) for row in zip(*columns, strict=True)]
    if "indices" in part:
        index = part["indices"]
        require(not normalized_flag(accessor_at(doc, index), "indices"), "broken normalized indices")
        indices = values(doc, blob, index, INDEX_CODES, 1)
    else:
        indices = range(count)
    require(not indices or max(indices) < count, "broken vertex index")
    ordered = [records[i] for i in indices]
    mode = part.get("mode", TRIANGLES)
    if mode in (TRIANGLES, TRIANGLE_STRIP, TRIANGLE_FAN):
        triangles = (min((a, b, c), (b, c, a), (c, a, b))
                     for a, b, c in oriented_triangles(ordered, mode))
        material = part.get("material")
        blended = False
        if material is not None:
            require(is_count(material) and material < len(doc["materials"]), "invalid material")
            blended = doc["materials"][material].get("alphaMode") == "BLEND"
        # Source-over blending depends on the draw order of overlapping faces.
        topology = tuple(triangles) if blended else Counter(triangles)
    else:
        topology = (exact(mode), ordered)
    return exact((part.get("material"), schema)), Counter(records), topology


def exact(value):
    """JSON text that keeps types apart, because Python calls `True` and `1` equal.

    1.0 and 1 are the same JSON number, and a packer may write either.
    """
    def plain(item):
        if isinstance(item, dict):
            return {key: plain(child) for key, child in item.items()}
        if isinstance(item, (list, tuple)):
            return [plain(child) for child in item]
        return int(item) if isinstance(item, float) and item.is_integer() else item
    return json.dumps(plain(value), sort_keys=True, default=bytes.hex)


def image_contract(doc, blob, image):
    """Compare embedded image content independently of buffer packing."""
    metadata = dict(image)
    if "uri" in metadata:
        header, sep, payload = metadata.pop("uri").partition(",")
        require(header.startswith("data:") and sep and "bufferView" not in metadata,
                "expected an embedded image")
        data = unquote_to_bytes(payload)
        if header.endswith(";base64"):
            data = base64.b64decode(data, validate=True)
        metadata.setdefault("mimeType", header[5:].split(";")[0])
    else:
        index = metadata.pop("bufferView")
        require(is_count(index) and index < len(doc["bufferViews"]), "invalid image bufferView")
        view = doc["bufferViews"][index]
        start, length = view.get("byteOffset", 0), view["byteLength"]
        require(is_count(view["buffer"]) and view["buffer"] == 0 and "uri" not in doc["buffers"][0]
                and is_count(start) and is_count(length) and length
                and start + length <= min(len(blob), doc["buffers"][0]["byteLength"]),
                "image is out of bounds")
        data = blob[start:start + length]
    return exact(metadata), hashlib.sha256(data).digest()


def animation_contract(doc, blob, animation, accessor_digests):
    """Resolve sampler IDs to typed digests shared across this document's animations."""
    samplers = []
    for source in animation["samplers"]:
        sampler = dict(source)
        sampler.setdefault("interpolation", "LINEAR")
        for field in ("input", "output"):
            index = source[field]
            row = accessor_at(doc, index)
            if index not in accessor_digests:
                data = values(doc, blob, index, ATTRIBUTE_CODES, WIDTHS[row["type"]])
                accessor_digests[index] = (row["type"], row["componentType"],
                                           normalized_flag(row, field), hashlib.sha256(data).digest())
            sampler[field] = accessor_digests[index]
        samplers.append(sampler)
    return dict(animation, samplers=samplers)


def present(row, *keys):
    """The fields a file states. An absent one is not the same as an explicit null."""
    return {key: row[key] for key in keys if key in row}


def contract(path):
    """What an optimized file must still say. VRM data names nodes by number."""
    doc, blob = load(path)
    names = [node.get("name") for node in doc.get("nodes", [])]
    parts = [part for mesh in doc.get("meshes", []) for part in mesh["primitives"]]
    accessor_digests = {}
    skins = []
    for skin in doc.get("skins", []):
        joints = []
        for joint in skin["joints"]:
            require(is_count(joint) and joint < len(names), f"skin joint {joint} is out of bounds")
            joints.append((joint, names[joint]))
        binds = None
        if "inverseBindMatrices" in skin:
            index = skin["inverseBindMatrices"]
            binds = (values(doc, blob, index, {FLOAT: "f"}, 16).tobytes(),
                     normalized_flag(accessor_at(doc, index), "inverseBindMatrices"))
        root = skin.get("skeleton")
        require("skeleton" not in skin or is_count(root) and root < len(names),
                f"skin skeleton {root} is out of bounds")
        skins.append(exact((root, joints, binds, present(skin, "extensions", "extras"))))
    return {
        "extensions": exact((sorted(doc.get("extensionsUsed", [])),
                             sorted(doc.get("extensionsRequired", [])))),
        "VRM data": exact(doc.get("extensions", {})),
        "node names": exact(names),
        "node metadata": exact([present(node, "extensions", "extras", "camera")
                                for node in doc.get("nodes", [])]),
        "node transforms and hierarchy": exact([
            {key: node.get(key, default) for key, default in NODE_DEFAULTS.items()}
            for node in doc.get("nodes", [])]),
        "cameras": exact(doc.get("cameras", [])),
        "scenes": exact((present(doc, "scene"), doc.get("scenes", []))),
        "textures": exact(doc.get("textures", [])),
        "samplers": exact(doc.get("samplers", [])),
        "images": [image_contract(doc, blob, image) for image in doc.get("images", [])],
        "animations": [exact(animation_contract(doc, blob, anim, accessor_digests))
                       for anim in doc.get("animations", [])],
        # The client tells the left eye from the right by mesh name.
        "mesh metadata": exact([present(mesh, "name", "extensions", "extras")
                                for mesh in doc.get("meshes", [])]),
        "primitive metadata": exact([present(part, "extensions", "extras") for part in parts]),
        "mesh bindings": exact([present(node, "mesh", "skin", "weights")
                                for node in doc.get("nodes", [])]),
        "mesh geometry": [(exact(present(mesh, "weights")), [geometry(doc, blob, part) for part in mesh["primitives"]])
                          for mesh in doc.get("meshes", [])],
        "skins": skins,
        "materials": [exact(m) for m in doc.get("materials", [])],
        "morph targets": Counter((part.get("material", -1), len(part.get("targets", [])))
                                 for part in parts),
        "attributes": Counter((part.get("material", -1), name)
                              for part in parts for name in part["attributes"]),
        "asset licence": exact(present(doc.get("asset", {}), "copyright")),
        # A packer may name itself as the generator, so that field is left out.
        "asset metadata": exact(present(doc.get("asset", {}), "extensions", "extras")),
        "root extras": exact(present(doc, "extras")),
    }


def _write_new_atomic(output, payload):
    """Write `payload` to a new `output` path via same-dir temp file + atomic link."""
    output.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = None
    try:
        with tempfile.NamedTemporaryFile(
            mode="wb",
            dir=output.parent,
            prefix=f".{output.name}.",
            suffix=".tmp",
            delete=False,
        ) as handle:
            tmp_path = Path(handle.name)
            handle.write(payload)
            handle.flush()
            os.fsync(handle.fileno())
        try:
            os.link(tmp_path, output)
        except FileExistsError as exc:
            raise ValueError(f"{output} exists") from exc
        except OSError:
            require(not (output.exists() or output.is_symlink()), f"{output} exists")
            with output.open("xb") as handle:
                handle.write(payload)
                handle.flush()
                os.fsync(handle.fileno())
    finally:
        if tmp_path is not None:
            try:
                tmp_path.unlink()
            except OSError:
                pass


def optimize(source, output, binary, avatar_tier=DEFAULT_AVATAR_BUDGET_TIER,
             enforce_avatar_budget=False):
    """Runs gltfpack on a copy and keeps the result only if nothing was lost.

    An enforced budget judges the packed file. A failure is reported as a fault
    and `output` is not written.
    """
    found = find_binary(binary)
    require(found, "gltfpack is not installed. Pass --gltfpack-bin or set GLTFPACK_BIN.")
    require(not (output.exists() or output.is_symlink()), f"{output} exists")
    before = contract(source)
    with TemporaryDirectory() as folder:
        # gltfpack picks the container by suffix and does not know .vrm.
        copy, packed = Path(folder, "in.glb"), Path(folder, "out.glb")
        shutil.copyfile(source, copy)
        try:
            result = subprocess.run(
                [str(found), "-i", str(copy), "-o", str(packed), *GLTFPACK_FLAGS],
                capture_output=True, encoding="utf-8", errors="replace", timeout=TIMEOUT_SECONDS)
        except subprocess.TimeoutExpired as exc:
            raise ValueError(f"gltfpack timed out after {TIMEOUT_SECONDS} s") from exc
        require(result.returncode == 0 and packed.is_file(),
                f"gltfpack exited {result.returncode}: {result.stderr.strip()}")
        after = contract(packed)
        lost = [key for key in before if before[key] != after[key]]
        require(not lost, f"gltfpack changed {', '.join(lost)}. Nothing was written.")
        report = inspect(packed, avatar_tier=avatar_tier,
                         is_avatar=is_vrm(source) or is_vrm(output))
        report["file"] = str(output)
        require(not report["faults"], f"gltfpack wrote a broken file: {report['faults']}")
        validation = check_file(packed)
        require(not validation["errors"],
                f"gltfpack wrote an invalid file: {validation['errors']}")
        if enforce_avatar_budget:
            enforce_budget(report)
            if report["faults"]:
                report["faults"].append("Nothing was written.")
                return report
        _write_new_atomic(output, packed.read_bytes())
    return report


def format_budget_report_text(reports):
    """Render a human-readable avatar triangle-budget report for CLI stdout."""
    lines = []
    for report in reports:
        budget = report["avatar_budget"]
        lines.append(
            f"{report['file']}: triangles={report['triangles']:,} "
            f"acmr={report['acmr']} atvr={report['atvr']}"
        )
        lines.append("  " + format_budget_line(budget))
        for warning in report.get("budget_warnings", []):
            lines.append(f"  warning: {warning}")
        for fault in report.get("faults", []):
            lines.append(f"  fault: {fault}")
    return "\n".join(lines)


def main(argv=None):
    parser = argparse.ArgumentParser(
        description=__doc__, allow_abbrev=False,
        formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--inspect", action="store_true", help="print metrics (default)")
    mode.add_argument("--check", action="store_true", help="exit 1 if a file has faults")
    mode.add_argument("--optimize", action="store_true", help="run gltfpack on a copy")
    parser.add_argument("paths", nargs="+", type=Path, help="GLB or VRM files")
    parser.add_argument("--output", type=Path, help="new file for --optimize")
    parser.add_argument("--gltfpack-bin", default=os.getenv("GLTFPACK_BIN") or "gltfpack")
    parser.add_argument("--avatar-tier", choices=tuple(AVATAR_TRIANGLE_BUDGETS),
                        default=DEFAULT_AVATAR_BUDGET_TIER,
                        help="avatar triangle-budget tier for --budget-report / --enforce-avatar-budget. "
                             "Every tier, lod1_mid and lod2_far included, is compared against "
                             "the inspected file's full triangle count")
    parser.add_argument("--budget-report", action="store_true",
                        help="output avatar triangle-budget audit report (JSON or text)")
    parser.add_argument("--budget-format", choices=("json", "text"),
                        help="output format, needs --budget-report (default: json)")
    parser.add_argument("--enforce-avatar-budget", action="store_true",
                        help="exit 1 if any VRM avatar exceeds its --avatar-tier fail triangle limit. "
                             "With --optimize only the packed file is judged, before it is written")
    args = parser.parse_args(argv)
    if args.optimize != (args.output is not None) or args.optimize and len(args.paths) != 1:
        parser.error("--optimize takes one file and --output")
    if args.budget_format and not args.budget_report:
        parser.error("--budget-format needs --budget-report")
    reports, failed = [], False
    for path in args.paths:
        try:
            reports.append(inspect(
                path,
                avatar_tier=args.avatar_tier,
                enforce_avatar_budget=args.enforce_avatar_budget and not args.optimize,
            ))
            if args.optimize:
                reports.append(optimize(
                    path,
                    args.output,
                    args.gltfpack_bin,
                    avatar_tier=args.avatar_tier,
                    enforce_avatar_budget=args.enforce_avatar_budget,
                ))
        except (OSError, ValueError, KeyError, IndexError, TypeError, AttributeError,
                struct.error) as exc:
            print(f"{path}: {exc or type(exc).__name__}", file=sys.stderr)
            failed = True
    if args.budget_report:
        if args.budget_format == "text":
            text = format_budget_report_text(reports)
            if text:
                print(text)
        else:
            print(json.dumps({
                "policy": AVATAR_TRIANGLE_BUDGETS,
                "tier": args.avatar_tier,
                "enforced": args.enforce_avatar_budget,
                "files": reports,
            }, indent=2))
    else:
        print(json.dumps(reports, indent=2))
    # With --optimize the first report is the source, which the budget does not judge.
    budget_failed = args.enforce_avatar_budget and any(
        report["avatar_budget"]["status"] == "fail" for report in reports[args.optimize:]
    )
    faults = (args.check and any(report["faults"] for report in reports)) or budget_failed
    return 2 if failed else int(faults)


if __name__ == "__main__":
    sys.exit(main())
