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
from collections import Counter
import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory

# Matches the cache behind the ratios that crates/elnath_client/src/mesh_lod.rs prints.
CACHE_VERTICES = 16
TIMEOUT_SECONDS = 600
TRIANGLES = 4
GLB_JSON, GLB_BIN = 0x4E4F534A, 0x004E4942
INDEX_CODES = {5121: "B", 5123: "H", 5125: "I"}
SIZES = {5120: 1, 5121: 1, 5122: 2, 5123: 2, 5125: 4, 5126: 4}
WIDTHS = {"SCALAR": 1, "VEC2": 2, "VEC3": 3, "VEC4": 4, "MAT2": 4, "MAT3": 9, "MAT4": 16}
FLOAT = 5126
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


def load(path):
    """Returns the JSON and binary chunks of a GLB container."""
    data = Path(path).read_bytes()
    require(len(data) >= 20, "not a GLB file")
    magic, version, size, length, kind = struct.unpack_from("<4sIIII", data)
    require((magic, version, size, kind) == (b"glTF", 2, len(data), GLB_JSON)
            and length <= len(data) - 20, "not a GLB file")
    doc = json.loads(data[20:20 + length])
    require(isinstance(doc, dict), "the JSON chunk is not an object")
    rest = 20 + length
    if rest == len(data):
        return doc, memoryview(b"")
    require(rest + 8 <= len(data), "truncated binary chunk")
    length, kind = struct.unpack_from("<II", data, rest)
    require(kind == GLB_BIN and rest + 8 + length <= len(data), "truncated binary chunk")
    return doc, memoryview(data)[rest + 8:rest + 8 + length]


def values(doc, blob, index, codes, width):
    """Reads one dense accessor, tightly packed or interleaved."""
    accessor = doc["accessors"][index]
    code = codes.get(accessor["componentType"])
    require(code and WIDTHS[accessor["type"]] == width, f"accessor {index} has the wrong type")
    require("sparse" not in accessor and "bufferView" in accessor,
            f"accessor {index} is sparse or empty")
    view = doc["bufferViews"][accessor["bufferView"]]
    require(view.get("buffer") == 0 and "uri" not in doc["buffers"][0],
            f"accessor {index} is outside the file")
    size = SIZES[accessor["componentType"]] * width
    stride = view.get("byteStride", size)
    start = view.get("byteOffset", 0) + accessor.get("byteOffset", 0)
    count = accessor["count"]
    end = start + (stride * (count - 1) + size if count else 0)
    limit = view.get("byteOffset", 0) + view["byteLength"]
    require(count >= 0 and start >= 0 and stride >= size and end <= min(limit, len(blob)),
            f"accessor {index} is out of bounds")
    raw = (blob[start:end] if stride == size
           else b"".join(blob[at:at + size] for at in range(start, end, stride)))
    out = array(code)
    out.frombytes(raw)
    if sys.byteorder == "big":
        out.byteswap()
    return out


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
    count = doc["accessors"][attributes["POSITION"]]["count"]
    for name, index in attributes.items():
        if doc["accessors"][index]["count"] != count:
            faults.append(f"{name} has {doc['accessors'][index]['count']} of {count} vertices")
    targets = part.get("targets", [])
    for i, target in enumerate(targets):
        if any(doc["accessors"][index]["count"] != count for index in target.values()):
            faults.append(f"morph target {i} does not match {count} vertices")
    if ("JOINTS_0" in attributes) != ("WEIGHTS_0" in attributes):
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
    if part.get("mode", TRIANGLES) != TRIANGLES:
        return row
    indices = (values(doc, blob, part["indices"], INDEX_CODES, 1)
               if "indices" in part else range(count))
    if len(indices) % 3:
        faults.append(f"{len(indices)} indices do not form triangles")
    if len(indices) and max(indices) >= count:
        faults.append(f"index {max(indices)} is past {count} vertices")
    row.update(triangles=len(indices) // 3, shaded=misses(indices), used=len(set(indices)))
    return row


def ratio(top, bottom):
    return round(top / bottom, 3) if bottom else None


def inspect(path):
    doc, blob = load(path)
    faults, rows = [], []
    for m, mesh in enumerate(doc.get("meshes", [])):
        for p, part in enumerate(mesh["primitives"]):
            found = []
            rows.append(primitive(doc, blob, part, found))
            faults += [f"mesh {m} primitive {p}: {fault}" for fault in found]
    total = {key: sum(row[key] for row in rows)
             for key in ("vertices", "triangles", "shaded", "used")}
    return dict(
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
        extensions=sorted(doc.get("extensionsUsed", [])),
        faults=faults,
    )


def contract(path):
    """What an optimized file must still say. VRM data names nodes by number."""
    doc, _ = load(path)
    names = [node.get("name") for node in doc.get("nodes", [])]
    parts = [part for mesh in doc.get("meshes", []) for part in mesh["primitives"]]
    return {
        "extensions": sorted(doc.get("extensionsUsed", [])),
        "VRM data": doc.get("extensions", {}),
        "node names": names,
        "skins": [[names[joint] for joint in skin["joints"]] for skin in doc.get("skins", [])],
        "materials": Counter(json.dumps(m, sort_keys=True) for m in doc.get("materials", [])),
        "morph targets": sorted({(part.get("material", -1), len(part.get("targets", [])))
                                 for part in parts}),
        "attributes": sorted({(part.get("material", -1), name)
                              for part in parts for name in part["attributes"]}),
        "asset licence": doc.get("asset", {}).get("copyright"),
    }


def optimize(source, output, binary):
    """Runs gltfpack on a copy and keeps the result only if nothing was lost."""
    found = shutil.which(binary)
    require(found, "gltfpack is not installed. Pass --gltfpack-bin or set GLTFPACK_BIN.")
    require(not output.exists(), f"{output} exists")
    before = contract(source)
    with TemporaryDirectory() as folder:
        # gltfpack picks the container by suffix and does not know .vrm.
        copy, packed = Path(folder, "in.glb"), Path(folder, "out.glb")
        shutil.copyfile(source, copy)
        try:
            result = subprocess.run(
                [str(Path(found).absolute()), "-i", str(copy), "-o", str(packed), *GLTFPACK_FLAGS],
                capture_output=True, encoding="utf-8", errors="replace", timeout=TIMEOUT_SECONDS)
        except subprocess.TimeoutExpired as exc:
            raise ValueError(f"gltfpack timed out after {TIMEOUT_SECONDS} s") from exc
        require(result.returncode == 0 and packed.is_file(),
                f"gltfpack exited {result.returncode}: {result.stderr.strip()}")
        after = contract(packed)
        lost = [key for key in before if before[key] != after[key]]
        require(not lost, f"gltfpack changed {', '.join(lost)}. Nothing was written.")
        report = inspect(packed)
        require(not report["faults"], f"gltfpack wrote a broken file: {report['faults']}")
        with output.open("xb") as stream:
            stream.write(packed.read_bytes())
    return dict(report, file=str(output))


def main(argv=None):
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--inspect", action="store_true", help="print metrics (default)")
    mode.add_argument("--check", action="store_true", help="exit 1 if a file has faults")
    mode.add_argument("--optimize", action="store_true", help="run gltfpack on a copy")
    parser.add_argument("paths", nargs="+", type=Path, help="GLB or VRM files")
    parser.add_argument("--output", type=Path, help="new file for --optimize")
    parser.add_argument("--gltfpack-bin", default=os.getenv("GLTFPACK_BIN") or "gltfpack")
    args = parser.parse_args(argv)
    if args.optimize != (args.output is not None) or args.optimize and len(args.paths) != 1:
        parser.error("--optimize takes one file and --output")
    reports, failed = [], False
    for path in args.paths:
        try:
            reports.append(inspect(path))
            if args.optimize:
                reports.append(optimize(path, args.output, args.gltfpack_bin))
        except (OSError, ValueError, KeyError, IndexError, TypeError, AttributeError,
                struct.error) as exc:
            print(f"{path}: {exc or type(exc).__name__}", file=sys.stderr)
            failed = True
    print(json.dumps(reports, indent=2))
    faults = args.check and any(report["faults"] for report in reports)
    return 2 if failed else int(faults)


if __name__ == "__main__":
    sys.exit(main())
