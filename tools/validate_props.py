#!/usr/bin/env python3
"""Check glTF, GLB and VRM files without changing them.

The built-in checks need only Python. If the Khronos glTF-Validator executable
is installed, it runs as well. Neither writes next to the asset.
"""
import argparse
from array import array
from collections import Counter
import json
import math
from pathlib import Path
import shutil
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory
from urllib.parse import unquote, urlsplit

_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)
    try:
        from _win_which import resolve_non_cwd_binary
    finally:
        sys.path.remove(_TOOLS_DIR)
else:
    from _win_which import resolve_non_cwd_binary

SUFFIXES = {".glb", ".gltf", ".vrm"}
MIB = 1 << 20
MAX_FILE_BYTES = 256 * MIB  # the avatar exporter's own limit
MAX_JSON_BYTES = 16 * MIB
TIMEOUT_SECONDS = 120

GLB_HEADER_BYTES = 12
CHUNK_HEADER_BYTES = 8
JSON_CHUNK = 0x4E4F534A
BIN_CHUNK = 0x004E4942
FLOAT = 5126
VEC3_FLOAT = struct.Struct("<3f")
# Component type: (struct code, bytes)
COMPONENTS = {5120: ("b", 1), 5121: ("B", 1), 5122: ("h", 2), 5123: ("H", 2), 5125: ("I", 4), FLOAT: ("f", 4)}
WIDTHS = {"SCALAR": 1, "VEC2": 2, "VEC3": 3, "VEC4": 4, "MAT2": 4, "MAT3": 9, "MAT4": 16}
MATRIX_ROWS = {"MAT2": 2, "MAT3": 3, "MAT4": 4}
SINGLETON_ATTRIBUTES = {
    "POSITION": {"VEC3"},
    "NORMAL": {"VEC3"},
    "TANGENT": {"VEC4"},
}
INDEXED_ATTRIBUTES = {
    "TEXCOORD": {"VEC2"},
    "COLOR": {"VEC3", "VEC4"},
    "JOINTS": {"VEC4"},
    "WEIGHTS": {"VEC4"},
}
INDEX_COMPONENT_TYPES = (5121, 5123, 5125)
JOINTS_COMPONENT_TYPES = (5121, 5123)
NON_NORMALIZED_COMPONENT_TYPES = (5125, FLOAT)
PRIMITIVE_MODES = range(7)
MORPH_SINGLETON_ATTRIBUTES = {
    "POSITION": {"VEC3"},
    "NORMAL": {"VEC3"},
    "TANGENT": {"VEC3"},
}
UNIT_TOLERANCE = 1e-2
WEIGHT_SUM_TOLERANCE = 1e-4
# Relative to the larger of 1 and the value.
BOUND_TOLERANCE = 1e-4
TRIANGLES_MODE = 4
TRIANGLE_STRIP_MODE = 5
TRIANGLE_FAN_MODE = 6

# Explicit per-tier VRM avatar triangle budgets aligned with Elnath's 1080p
# <= 16.6 ms p95 GPU budget and measured runtime LOD tiers:
#   traveler-layered.vrm: 75,776 near (LOD0)
#     26,147 mid (14-32 m) / 13,352 far (>= 32 m)
#   yura.vrm (legacy dense export): 867,696 near / 217,560 mid / 72,281 far
AVATAR_TRIANGLE_BUDGETS = {
    "hero_lod0": {
        "warn": 150_000,
        "fail": 250_000,
        "description": "Hero / flagship playable VRM avatar at near distance (< 14 m)",
    },
    "standard_lod0": {
        "warn": 80_000,
        "fail": 120_000,
        "description": "Standard resident / multiplayer traveler VRM avatar at near distance (< 14 m)",
    },
    "lod1_mid": {
        "warn": 40_000,
        "fail": 65_000,
        "description": "Medium-distance avatar LOD tier (14-32 m, ~25% mesh_lod target)",
    },
    "lod2_far": {
        "warn": 16_000,
        "fail": 25_000,
        "description": "Far-distance avatar LOD tier (>= 32 m, ~6-18% mesh_lod target)",
    },
}
DEFAULT_AVATAR_BUDGET_TIER = "hero_lod0"


def evaluate_avatar_budget(triangles, tier=DEFAULT_AVATAR_BUDGET_TIER, is_avatar=True):
    """Evaluate a triangle count against the named Elnath avatar budget tier."""
    if tier not in AVATAR_TRIANGLE_BUDGETS:
        raise ValueError(f"Unknown avatar budget tier {tier!r}")
    if not is_count(triangles):
        raise ValueError(f"Invalid triangle count {triangles!r}")
    spec = AVATAR_TRIANGLE_BUDGETS[tier]
    warn_limit = spec["warn"]
    fail_limit = spec["fail"]
    if not is_avatar:
        return {
            "applicable": False,
            "tier": tier,
            "triangles": triangles,
            "warn_limit": warn_limit,
            "fail_limit": fail_limit,
            "status": "not_applicable",
            "message": "not a VRM avatar",
        }
    status = "fail" if triangles > fail_limit else "warn" if triangles > warn_limit else "pass"
    over_warn = max(0, triangles - warn_limit)
    over_fail = max(0, triangles - fail_limit)
    if status == "fail":
        message = f"{triangles:,} tris exceeds {fail_limit:,} fail limit for {tier} by {over_fail:,}"
    elif status == "warn":
        message = (
            f"{triangles:,} tris exceeds {warn_limit:,} warn limit for {tier} by {over_warn:,} "
            f"(fail > {fail_limit:,})"
        )
    else:
        message = f"{triangles:,} tris <= {warn_limit:,} warn limit for {tier} (fail > {fail_limit:,})"
    return {
        "applicable": True,
        "tier": tier,
        "triangles": triangles,
        "warn_limit": warn_limit,
        "fail_limit": fail_limit,
        "utilization_warn_pct": round(triangles * 100.0 / warn_limit, 1),
        "utilization_fail_pct": round(triangles * 100.0 / fail_limit, 1),
        "over_warn": over_warn,
        "over_fail": over_fail,
        "status": status,
        "message": message,
    }


def format_budget_line(budget):
    """Concise single-line text summary of an avatar triangle-budget evaluation."""
    if not budget.get("applicable"):
        return f"avatar_budget[{budget['tier']}]: N/A ({budget['message']})"
    return (
        f"avatar_budget[{budget['tier']}]: {budget['status'].upper()} "
        f"{budget['triangles']:,} tris "
        f"(warn<={budget['warn_limit']:,}, fail<={budget['fail_limit']:,}, "
        f"{budget['utilization_fail_pct']:.1f}% of fail cap)"
    )


def attribute_types(name):
    """Allowed glTF accessor types and family for a standard attribute name."""
    if name in SINGLETON_ATTRIBUTES:
        return SINGLETON_ATTRIBUTES[name], name
    prefix, sep, suffix = name.partition("_")
    if sep == "_" and prefix in INDEXED_ATTRIBUTES and suffix.isascii() and suffix.isdigit():
        return INDEXED_ATTRIBUTES[prefix], prefix
    return None, None

# VRMC_vrm 1.0. The first three meta fields are the only required ones.
REQUIRED_META = ("name", "authors", "licenseUrl")
VRM_LICENSE_URL = "https://vrm.dev/licenses/1.0/"
PERMISSIONS = {
    "avatarPermission": {"onlyAuthor", "onlySeparatelyLicensedPerson", "everyone"},
    "commercialUsage": {"personalNonProfit", "personalProfit", "corporation"},
    "creditNotation": {"required", "unnecessary"},
    "modification": {"prohibited", "allowModification", "allowModificationRedistribution"},
    "allowRedistribution": {True, False},
    "allowExcessivelyViolentUsage": {True, False},
    "allowExcessivelySexualUsage": {True, False},
    "allowPoliticalOrReligiousUsage": {True, False},
    "allowAntisocialOrHateUsage": {True, False},
}
REQUIRED_BONES = ("hips", "spine", "head", *(
    side + bone for side in ("left", "right")
    for bone in ("UpperLeg", "LowerLeg", "Foot", "UpperArm", "LowerArm", "Hand")))
# crates/elnath_client/src/secondary/soft_tissue.rs
SOFT_MASKS = tuple(f"_SOFT_{part}" for part in (
    "BREAST_L", "BREAST_R", "GLUTE_L", "GLUTE_R", "THIGH_INNER_L", "THIGH_INNER_R",
    "THIGH_OUTER_L", "THIGH_OUTER_R", "BELLY"))

VALIDATOR_HINT = ("Khronos glTF-Validator was not found. Install a release from "
                  "https://github.com/KhronosGroup/glTF-Validator/releases or pass --gltf-validator PATH.")


class Broken(ValueError):
    """The container cannot be read far enough to check its contents."""


def reject_constant(name):
    raise Broken(f"JSON contains {name}")


def unique_object(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise Broken("JSON repeats a key")
    return result


def parse_json(data):
    if len(data) > MAX_JSON_BYTES:
        raise Broken(f"JSON exceeds {MAX_JSON_BYTES // MIB} MiB")
    try:
        document = json.loads(data.decode("utf-8"), parse_constant=reject_constant,
                              object_pairs_hook=unique_object)
    except Broken:
        raise
    except (ValueError, RecursionError) as error:  # ValueError covers bad UTF-8, bad JSON and oversized integers
        raise Broken(f"JSON is invalid: {error}") from error
    if not isinstance(document, dict):
        raise Broken("JSON root is not an object")
    return document


def split_glb(data):
    """The JSON document and the BIN chunk, or None without one."""
    if len(data) < GLB_HEADER_BYTES:
        raise Broken("GLB header is truncated")
    magic, version, length = struct.unpack_from("<4sII", data)
    if magic != b"glTF":
        raise Broken("GLB magic is not glTF")
    if version != 2:
        raise Broken(f"GLB version is {version}, expected 2")
    if length != len(data):
        raise Broken(f"GLB header says {length} bytes, the file has {len(data)}")
    chunks = []
    at = GLB_HEADER_BYTES
    while at < length:
        if length - at < CHUNK_HEADER_BYTES:
            raise Broken("GLB chunk header is truncated")
        size, kind = struct.unpack_from("<II", data, at)
        at += CHUNK_HEADER_BYTES
        if size % 4:
            raise Broken("GLB chunk length is not a multiple of 4")
        if size > length - at:
            raise Broken("GLB chunk runs past the end of the file")
        chunks.append((kind, at, size))
        at += size
    if not chunks or chunks[0][0] != JSON_CHUNK:
        raise Broken("First GLB chunk is not JSON")
    if any(kind == JSON_CHUNK for kind, _, _ in chunks[1:]) or any(kind == BIN_CHUNK for kind, _, _ in chunks[2:]):
        raise Broken("GLB has a repeated or misplaced JSON or BIN chunk")
    _, start, size = chunks[0]
    if size > MAX_JSON_BYTES:
        raise Broken(f"JSON exceeds {MAX_JSON_BYTES // MIB} MiB")
    document = parse_json(data[start:start + size])
    if len(chunks) > 1 and chunks[1][0] == BIN_CHUNK:
        _, start, size = chunks[1]
        return document, memoryview(data)[start:start + size]
    return document, None


def is_count(value):
    return type(value) is int and value >= 0


def is_number(value):
    if type(value) not in (int, float):
        return False
    try:
        return math.isfinite(value)
    except OverflowError:
        return False


def is_safe_relative_uri(uri):
    """Return True if a non-data glTF external URI stays inside the asset directory."""
    if not isinstance(uri, str) or not uri or "\x00" in uri or "?" in uri or "#" in uri:
        return False
    try:
        parsed = urlsplit(uri)
    except ValueError:
        return False
    if parsed.scheme or parsed.netloc or parsed.query or parsed.fragment:
        return False
    decoded = unquote(parsed.path)
    if not decoded or "\x00" in decoded:
        return False
    if decoded.startswith(("/", "\\")) or (len(decoded) >= 2 and decoded[1] == ":"):
        return False
    depth = 0
    for segment in decoded.replace("\\", "/").split("/"):
        if segment in ("", "."):
            continue
        if segment == "..":
            depth -= 1
            if depth < 0:
                return False
        else:
            depth += 1
    return depth > 0


class Checker:
    def __init__(self, document, binary, embedded):
        self.document = document
        self.binary = binary
        self.embedded = embedded  # GLB and VRM files must carry their own buffer
        self.errors = []
        self.warnings = []
        self.triangles = 0
        self.layouts = {}
        self.index_max = {}
        self.expanded_bytes = 0
        self.normalized_errors_reported = set()

    def error(self, text):
        self.errors.append(text)

    def rows(self, key):
        """A top-level array. Rows of the wrong shape are reported and become empty."""
        value = self.document.get(key, [])
        if not isinstance(value, list):
            self.error(f"{key} is not an array")
            return []
        for i, row in enumerate(value):
            if not isinstance(row, dict):
                self.error(f"{key}[{i}] is not an object")
        return [row if isinstance(row, dict) else {} for row in value]

    def index(self, value, rows, where):
        if type(value) is int and 0 <= value < len(rows):
            return True
        self.error(f"{where} points at {value!r}, outside 0..{len(rows) - 1}")
        return False

    def run(self):
        for key in ("buffers", "bufferViews", "accessors", "nodes", "meshes", "skins", "materials",
                    "textures", "samplers", "images", "scenes", "animations"):
            setattr(self, key, self.rows(key))
        asset = self.document.get("asset")
        version = asset.get("version") if isinstance(asset, dict) else None
        if not isinstance(version, str) or version.split(".")[0] != "2":
            self.error(f"asset.version is {version!r}, expected 2.x")
        self.normals = set()
        for mesh in self.meshes:
            primitives = mesh.get("primitives")
            for primitive in primitives if isinstance(primitives, list) else []:
                attributes = primitive.get("attributes") if isinstance(primitive, dict) else None
                normal = attributes.get("NORMAL") if isinstance(attributes, dict) else None
                if type(normal) is int:
                    self.normals.add(normal)
        self.check_buffers()
        for i in range(len(self.accessors)):
            self.check_accessor(i)
        self.check_nodes()
        self.check_meshes()
        self.check_skins()
        self.check_accessor_normalized()
        self.check_materials()
        self.check_images()
        self.check_animations()
        self.check_spring_bone_if_present()

    def check_buffers(self):
        for i, buffer in enumerate(self.buffers):
            length = buffer.get("byteLength")
            if not is_count(length) or not length:
                self.error(f"buffers[{i}].byteLength is {length!r}")
            elif "uri" in buffer:
                if self.embedded:
                    self.error(f"buffers[{i}] points outside the file")
                elif not isinstance(buffer["uri"], str):
                    self.error(f"buffers[{i}].uri is not a string")
                elif not buffer["uri"].startswith("data:") and not is_safe_relative_uri(buffer["uri"]):
                    self.error(f"buffers[{i}].uri escapes the asset directory")
                else:
                    self.warnings.append(f"buffers[{i}] data is external and was not read")
            elif i or self.binary is None:
                self.error(f"buffers[{i}] has no data")
            elif not length <= len(self.binary) <= length + 3:
                self.error(f"buffers[0] says {length} bytes, the BIN chunk has {len(self.binary)}")
        for i, view in enumerate(self.bufferViews):
            where = f"bufferViews[{i}]"
            if not self.index(view.get("buffer"), self.buffers, f"{where}.buffer"):
                continue
            offset, length = view.get("byteOffset", 0), view.get("byteLength")
            if not is_count(offset) or not is_count(length) or not length:
                self.error(f"{where} has an invalid offset or length")
                continue
            size = self.buffers[view["buffer"]].get("byteLength")
            if is_count(size) and offset + length > size:
                self.error(f"{where} runs past its buffer")
            stride = view.get("byteStride")
            if stride is not None and not (type(stride) is int and 4 <= stride <= 252 and stride % 4 == 0):
                self.error(f"{where}.byteStride is {stride!r}")

    def read_view(self, source, count, element, size, where, *, sparse=False):
        """Check the range even when the bytes are external and cannot be read."""
        index = source.get("bufferView")
        if not self.index(index, self.bufferViews, f"{where}.bufferView"):
            return
        view = self.bufferViews[index]
        if sparse and ("byteStride" in view or "target" in view):
            self.error(f"{where} requires a tightly packed view without a target")
            return
        stride = view.get("byteStride", element)
        offset = source.get("byteOffset", 0)
        start, room = view.get("byteOffset", 0), view.get("byteLength")
        if not all(map(is_count, (offset, start, room, stride))) or stride < element:
            self.error(f"{where} has an invalid offset or stride")
            return
        if offset % size or (offset + start) % size:
            self.error(f"{where} is not aligned to {size} bytes")
            return
        length = stride * (count - 1) + element
        if offset + length > room:
            self.error(f"{where} runs past its buffer view")
            return
        if (view.get("buffer") != 0 or self.binary is None or not self.buffers
                or "uri" in self.buffers[0] or start + offset + length > len(self.binary)):
            return  # check_buffers reported external data or a broken view
        return self.binary[start + offset:start + offset + length], stride

    def sparse_data(self, sparse, count, element, size, where):
        n = sparse.get("count") if isinstance(sparse, dict) else None
        if not is_count(n) or not 0 < n <= count:
            self.error(f"{where}.count is invalid")
            return
        indices, values = sparse.get("indices"), sparse.get("values")
        if not isinstance(indices, dict) or not isinstance(values, dict):
            self.error(f"{where} requires indices and values objects")
            return
        component = indices.get("componentType")
        if type(component) is not int or component not in INDEX_COMPONENT_TYPES:
            self.error(f"{where}.indices.componentType is invalid")
            return
        code, width = COMPONENTS[component]
        ids = self.read_view(indices, n, width, width, f"{where}.indices", sparse=True)
        data = self.read_view(values, n, element, size, f"{where}.values", sparse=True)
        if ids and data:
            return struct.iter_unpack("<" + code, ids[0]), data[0]

    def accessor_layout(self, accessor, count, element, size, where):
        base = None
        if "bufferView" in accessor:
            base = self.read_view(accessor, count, element, size, where)
            if "sparse" not in accessor:
                return base
        elif accessor.get("byteOffset", 0) != 0 or type(accessor.get("byteOffset", 0)) is not int:
            self.error(f"{where} has an offset without a buffer view")
            return
        updates = None
        if "sparse" in accessor:
            updates = self.sparse_data(accessor["sparse"], count, element, size, f"{where}.sparse")
            if not updates or ("bufferView" in accessor and not base):
                return
        # A tiny document can declare arbitrarily large implicit zero buffers.
        self.expanded_bytes += count * element
        if self.expanded_bytes > MAX_FILE_BYTES:
            self.error(f"{where} exceeds the expanded accessor byte limit")
            return
        packed = bytearray(count * element)
        if base:
            span, stride = base
            if stride == element:
                packed[:] = span
            else:
                for i in range(count):
                    packed[i * element:(i + 1) * element] = span[i * stride:i * stride + element]
        if updates:
            indices, data = updates
            previous = -1
            for i, (index,) in enumerate(indices):
                if not previous < index < count:
                    self.error(f"{where}.sparse indices must increase strictly within 0..{count - 1}")
                    return
                # Substitutions must not hide non-finite floats in the original buffer.
                if base and accessor["componentType"] == FLOAT:
                    original = struct.unpack_from(f"<{element // size}f", packed, index * element)
                    if not all(map(math.isfinite, original)):
                        self.error(f"{where} contains NaN or infinity")
                        return
                packed[index * element:(index + 1) * element] = data[i * element:(i + 1) * element]
                previous = index
        return memoryview(packed), element

    def check_accessor(self, i):
        accessor = self.accessors[i]
        where = f"accessors[{i}]"
        kind, component, count = (accessor.get(k) for k in ("type", "componentType", "count"))
        if (not isinstance(kind, str) or kind not in WIDTHS or type(component) is not int
                or component not in COMPONENTS or not is_count(count) or not count):
            self.error(f"{where} has an invalid type, componentType or count")
            return
        if "normalized" in accessor and type(accessor["normalized"]) is not bool:
            self.error(f"{where}.normalized must be a boolean")
            self.normalized_errors_reported.add(i)
        width = WIDTHS[kind]
        for key in ("min", "max"):
            bound = accessor.get(key)
            if bound is not None and not (isinstance(bound, list) and len(bound) == width
                                          and all(map(is_number, bound))):
                self.error(f"{where}.{key} is not {width} finite numbers")
                accessor[key] = None
        low, high = accessor.get("min"), accessor.get("max")
        if low and high and any(a > b for a, b in zip(low, high)):
            self.error(f"{where} has min above max")
        size = COMPONENTS[component][1]
        rows = MATRIX_ROWS.get(kind)
        # Matrix columns start on four-byte boundaries.
        element = rows * (rows * size + 3 & ~3) if rows else width * size
        layout = self.accessor_layout(accessor, count, element, size, where)
        if layout is None:
            return
        self.layouts[i] = layout
        span, stride = layout
        if component != FLOAT:
            if low or high:
                code = COMPONENTS[component][0]
                col_bytes = rows * size if rows else 0
                col_stride = (col_bytes + 3) & ~3 if rows else 0
                if rows and col_stride != col_bytes:
                    col_unpack = struct.Struct(f"<{rows}{code}")
                    actual_min = None
                    actual_max = None
                    for item_idx in range(count):
                        base_off = item_idx * stride
                        if actual_min is None:
                            first = []
                            for col in range(rows):
                                first.extend(col_unpack.unpack_from(span, base_off + col * col_stride))
                            actual_min = list(first)
                            actual_max = first
                        else:
                            for col in range(rows):
                                axis_base = col * rows
                                for r_idx, val in enumerate(col_unpack.unpack_from(span, base_off + col * col_stride)):
                                    axis = axis_base + r_idx
                                    if val < actual_min[axis]:
                                        actual_min[axis] = val
                                    if val > actual_max[axis]:
                                        actual_max[axis] = val
                    if low and any(a != b for a, b in zip(actual_min, low)):
                        self.error(f"{where}.min does not match its data")
                    if high and any(a != b for a, b in zip(actual_max, high)):
                        self.error(f"{where}.max does not match its data")
                else:
                    packed_span = span
                    if stride != element:
                        packed = bytearray()
                        for row_idx in range(count):
                            packed += span[row_idx * stride:row_idx * stride + element]
                        packed_span = packed
                    int_arr = array(code)
                    if int_arr.itemsize == size:
                        int_arr.frombytes(packed_span)
                        if sys.byteorder == "big":
                            int_arr.byteswap()
                        int_vals = int_arr
                    else:
                        int_vals = [v for (v,) in struct.iter_unpack("<" + code, packed_span)]
                    for key, bound, pick in (("min", low, min), ("max", high, max)):
                        if bound:
                            actual = [pick(int_vals[axis::width]) for axis in range(width)]
                            if any(a != b for a, b in zip(actual, bound)):
                                self.error(f"{where}.{key} does not match its data")
            return
        if stride != element:
            packed = bytearray()
            for row in range(count):
                packed += span[row * stride:row * stride + element]
            span = packed
        values = array("f")
        values.frombytes(span)
        if sys.byteorder == "big":
            values.byteswap()
        # A sum of finite 32-bit floats cannot overflow a 64-bit one.
        if not math.isfinite(sum(values)):
            self.error(f"{where} contains NaN or infinity")
            return
        if i in self.normals and width == 3:
            bad = sum(abs(math.hypot(*normal) - 1) > UNIT_TOLERANCE
                      for normal in VEC3_FLOAT.iter_unpack(span))
            if bad:
                self.warnings.append(f"{where} has {bad} normals that are not of unit length")
        for key, bound, pick in (("min", low, min), ("max", high, max)):
            if bound:
                actual = [pick(values[axis::width]) for axis in range(width)]
                if any(abs(a - b) > BOUND_TOLERANCE * max(1, abs(a)) for a, b in zip(actual, bound)):
                    self.error(f"{where}.{key} does not match its data")

    def check_nodes(self):
        parents = {}
        for i, node in enumerate(self.nodes):
            where = f"nodes[{i}]"
            for key, width in (("translation", 3), ("rotation", 4), ("scale", 3), ("matrix", 16)):
                value = node.get(key)
                if value is None:
                    continue
                if not (isinstance(value, list) and len(value) == width and all(map(is_number, value))):
                    self.error(f"{where}.{key} is not {width} finite numbers")
                elif key == "rotation" and abs(math.hypot(*value) - 1) > UNIT_TOLERANCE:
                    self.error(f"{where}.rotation is not a unit quaternion")
                elif key == "scale" and not all(value):
                    self.warnings.append(f"{where}.scale has a zero axis")
            if "matrix" in node and any(key in node for key in ("translation", "rotation", "scale")):
                self.error(f"{where} has both a matrix and separate transforms")
            for key, rows in (("mesh", self.meshes), ("skin", self.skins)):
                if key in node:
                    self.index(node[key], rows, f"{where}.{key}")
            children = node.get("children", [])
            if not isinstance(children, list):
                self.error(f"{where}.children is not an array")
                continue
            for child in children:
                if self.index(child, self.nodes, f"{where}.children"):
                    if child in parents:
                        self.error(f"nodes[{child}] has two parents")
                    parents[child] = i
        settled = set()
        for start in range(len(self.nodes)):
            path = set()
            at = start
            while at is not None and at not in settled:
                if at in path:
                    self.error(f"nodes[{at}] is its own ancestor")
                    break
                path.add(at)
                at = parents.get(at)
            settled |= path
        for i, scene in enumerate(self.scenes):
            roots = scene.get("nodes", [])
            for root in roots if isinstance(roots, list) else [roots]:
                self.index(root, self.nodes, f"scenes[{i}].nodes")
        if "scene" in self.document:
            self.index(self.document["scene"], self.scenes, "scene")

    def check_meshes(self):
        if not self.meshes:
            self.error("The file has no meshes")
        # One mesh can be instantiated with several different joint palettes.
        limits = {}
        for node in self.nodes:
            mesh, skin = node.get("mesh"), node.get("skin")
            if is_count(mesh) and is_count(skin) and skin < len(self.skins):
                joints = self.skins[skin].get("joints")
                if isinstance(joints, list):
                    limits[mesh] = min(limits.get(mesh, len(joints)), len(joints))
        for i, mesh in enumerate(self.meshes):
            primitives = mesh.get("primitives")
            if not isinstance(primitives, list) or not primitives:
                self.error(f"meshes[{i}] has no primitives")
                continue
            for j, primitive in enumerate(primitives):
                self.check_primitive(primitive, f"meshes[{i}].primitives[{j}]", limits.get(i))

    def attribute_rows(self, index):
        """Use effective values. Missing layouts were already diagnosed or warned."""
        if index not in self.layouts:
            return iter(())
        span, stride = self.layouts[index]
        row = self.accessors[index]
        unpack = struct.Struct("<" + str(WIDTHS[row["type"]]) + COMPONENTS[row["componentType"]][0])
        if stride == unpack.size:
            return unpack.iter_unpack(span)
        return (unpack.unpack_from(span, offset) for offset in range(0, len(span), stride))

    def check_weights(self, streams, where):
        # glTF normalizes across all WEIGHTS_n sets of the same vertex. Stored
        # integers must add up exactly. One byte step is 257 short steps.
        exact = all(scale > 1 for _, scale in streams)
        for vertex, rows in enumerate(zip(*(stream for stream, _ in streams))):
            total = 0
            for row, (_, scale) in zip(rows, streams):
                if not all(math.isfinite(x) and x >= 0 for x in row):
                    self.error(f"{where} vertex {vertex} has negative or non-finite skin weights")
                    return
                total += sum(row) * (65535 // scale) if exact else sum(row) / scale
            if exact:
                wrong, total = total != 65535, total / 65535
            else:
                wrong = abs(total - 1) > WEIGHT_SUM_TOLERANCE
            if wrong:
                self.error(f"{where} vertex {vertex} skin weights sum to {total}, expected 1")
                return

    def check_primitive(self, primitive, where, joint_limit):
        attributes = primitive.get("attributes") if isinstance(primitive, dict) else None
        if not isinstance(attributes, dict) or "POSITION" not in attributes:
            self.error(f"{where} has no POSITION")
            return
        counts = set()
        joints_sets = set()
        weights_sets = set()
        weights = []
        for name, accessor in attributes.items():
            allowed, family = attribute_types(name)
            if family == "JOINTS":
                joints_sets.add(name.partition("_")[2])
            elif family == "WEIGHTS":
                weights_sets.add(name.partition("_")[2])
            if not self.index(accessor, self.accessors, f"{where}.{name}"):
                continue
            row = self.accessors[accessor]
            counts.add(str(row.get("count")))
            component = row.get("componentType")
            normalized = row.get("normalized", False)
            if name in SOFT_MASKS:
                if (row.get("type"), component) != ("SCALAR", FLOAT) or normalized is not False:
                    self.error(f"{where}.{name} is not a float scalar")
                    if normalized is not False:
                        self.normalized_errors_reported.add(accessor)
                elif any(not 0 <= x <= 1 for x, in self.attribute_rows(accessor)):
                    self.error(f"{where}.{name} must contain finite values in [0, 1]")
            elif not name.startswith("_"):
                if allowed is None:
                    self.error(f"{where}.{name} is not a glTF attribute")
                elif str(row.get("type")) not in allowed:
                    self.error(f"{where}.{name} has type {row.get('type')!r}")
                elif family in SINGLETON_ATTRIBUTES:
                    if component != FLOAT or normalized is not False:
                        self.error(f"{where}.{name} expected FLOAT ({FLOAT}) without normalization")
                        if normalized is not False:
                            self.normalized_errors_reported.add(accessor)
                elif family == "JOINTS":
                    if component not in JOINTS_COMPONENT_TYPES or normalized is not False:
                        self.error(f"{where}.{name} expected 5121 or 5123 without normalization")
                        if normalized is not False:
                            self.normalized_errors_reported.add(accessor)
                    elif joint_limit is not None:
                        rows = self.attribute_rows(accessor)
                        if any(max(indices) >= joint_limit for indices in rows):
                            self.error(f"{where}.{name} joint index outside 0..{joint_limit - 1}")
                elif family == "WEIGHTS":
                    if component == FLOAT and normalized is False:
                        scale = 1
                    elif component in JOINTS_COMPONENT_TYPES and normalized is True:
                        scale = 255 if component == 5121 else 65535
                    else:
                        self.error(f"{where}.{name} expected FLOAT or normalized unsigned byte/short")
                        if normalized is not False:
                            self.normalized_errors_reported.add(accessor)
                        continue
                    weights.append((self.attribute_rows(accessor), scale))
            if name == "POSITION" and not (row.get("min") and row.get("max")):
                self.error(f"{where}.POSITION has no finite bounds")
        if len(counts) > 1:
            self.error(f"{where} has attributes of different lengths")
        if joints_sets != weights_sets:
            self.error(f"{where} has joints or weights without the other")
        if joint_limit is not None and not {"JOINTS_0", "WEIGHTS_0"} <= attributes.keys():
            self.error(f"{where} is bound to a skin and requires JOINTS_0 and WEIGHTS_0")
        if weights and len(weights) == len(weights_sets):
            self.check_weights(weights, where)
        if "indices" in primitive and self.index(primitive["indices"], self.accessors, f"{where}.indices"):
            idx_acc = primitive["indices"]
            idx_row = self.accessors[idx_acc]
            if idx_row.get("normalized", False) is not False:
                self.error(f"{where}.indices must not be normalized")
                self.normalized_errors_reported.add(idx_acc)
            if idx_row.get("type") != "SCALAR" or idx_row.get("componentType") not in INDEX_COMPONENT_TYPES:
                self.error(
                    f"{where}.indices has type {idx_row.get('type')!r} and componentType "
                    f"{idx_row.get('componentType')!r}, expected SCALAR with 5121, 5123 or 5125"
                )
            else:
                pos_acc = attributes.get("POSITION")
                vertex_count = (
                    self.accessors[pos_acc].get("count")
                    if type(pos_acc) is int and 0 <= pos_acc < len(self.accessors)
                    else None
                )
                if is_count(vertex_count):
                    if idx_acc in self.layouts:
                        max_idx = self.index_max.get(idx_acc)
                        if max_idx is None:
                            span, stride = self.layouts[idx_acc]
                            code, size = COMPONENTS[idx_row["componentType"]]
                            arr = array(code)
                            if stride == size and arr.itemsize == size:
                                arr.frombytes(span)
                                if sys.byteorder == "big":
                                    arr.byteswap()
                                max_idx = max(arr)
                            else:
                                max_idx = max(v for (v,) in self.attribute_rows(idx_acc))
                            self.index_max[idx_acc] = max_idx
                        if max_idx >= vertex_count:
                            self.error(
                                f"{where}.indices references vertex {max_idx}, outside 0..{vertex_count - 1}"
                            )
                    else:
                        idx_high = idx_row.get("max")
                        if (isinstance(idx_high, list) and len(idx_high) == 1
                                and is_number(idx_high[0]) and idx_high[0] >= vertex_count):
                            self.error(
                                f"{where}.indices max {idx_high[0]} is outside 0..{vertex_count - 1}"
                            )
        mode = primitive.get("mode", TRIANGLES_MODE)
        if type(mode) is not int or mode not in PRIMITIVE_MODES:
            self.error(f"{where}.mode is {mode!r}, expected an integer in 0..6")
        elem_count = None
        if "indices" in primitive:
            idx_acc = primitive["indices"]
            if type(idx_acc) is int and 0 <= idx_acc < len(self.accessors):
                elem_count = self.accessors[idx_acc].get("count")
        else:
            pos_acc = attributes.get("POSITION")
            if type(pos_acc) is int and 0 <= pos_acc < len(self.accessors):
                elem_count = self.accessors[pos_acc].get("count")
        if is_count(elem_count):
            if mode == TRIANGLES_MODE:
                if elem_count % 3 != 0:
                    self.error(
                        f"{where} has {elem_count} indices/vertices, not divisible by 3 for TRIANGLES mode"
                    )
                self.triangles += elem_count // 3
            elif mode in (TRIANGLE_STRIP_MODE, TRIANGLE_FAN_MODE):
                self.triangles += max(0, elem_count - 2)
        if "material" in primitive:
            self.index(primitive["material"], self.materials, f"{where}.material")
        if "material" not in primitive:
            self.warnings.append(f"{where} has no material")
        if "targets" in primitive:
            targets = primitive["targets"]
            if not isinstance(targets, list):
                self.error(f"{where}.targets must be an array")
                targets = []
        else:
            targets = []
        for target_index, target in enumerate(targets):
            if not isinstance(target, dict):
                self.error(f"{where} has an invalid morph target")
                continue
            for name, accessor in target.items():
                morph_where = f"{where} morph[{target_index}] {name}"
                if not self.index(accessor, self.accessors, morph_where):
                    continue
                row = self.accessors[accessor]
                if str(row.get("count")) not in counts:
                    self.error(f"{where} morph {name} has a different length")
                component = row.get("componentType")
                normalized = row.get("normalized", False)
                if name in MORPH_SINGLETON_ATTRIBUTES:
                    if str(row.get("type")) not in MORPH_SINGLETON_ATTRIBUTES[name]:
                        self.error(f"{morph_where} has type {row.get('type')!r}, expected VEC3")
                    if component != FLOAT or normalized is not False:
                        self.error(f"{morph_where} expected FLOAT ({FLOAT}) without normalization")
                        if normalized is not False:
                            self.normalized_errors_reported.add(accessor)
                    if name == "POSITION" and not (row.get("min") and row.get("max")):
                        self.error(f"{morph_where} has no finite bounds")
                elif not name.startswith("_"):
                    allowed, family = attribute_types(name)
                    if allowed is None or family not in ("TEXCOORD", "COLOR"):
                        self.error(f"{morph_where} is not a valid glTF morph target attribute")
                    elif str(row.get("type")) not in allowed:
                        self.error(f"{morph_where} has type {row.get('type')!r}")

    def check_skins(self):
        for i, skin in enumerate(self.skins):
            joints = skin.get("joints")
            if not isinstance(joints, list) or not joints:
                self.error(f"skins[{i}] has no joints")
                continue
            for joint in joints:
                self.index(joint, self.nodes, f"skins[{i}].joints")
            if len(set(map(str, joints))) != len(joints):
                self.error(f"skins[{i}] repeats a joint")
            if "skeleton" in skin:
                self.index(skin["skeleton"], self.nodes, f"skins[{i}].skeleton")
            if "inverseBindMatrices" in skin and self.index(
                    skin["inverseBindMatrices"], self.accessors, f"skins[{i}].inverseBindMatrices"):
                ibm_acc = skin["inverseBindMatrices"]
                binds = self.accessors[ibm_acc]
                if binds.get("type") != "MAT4":
                    self.error(f"skins[{i}].inverseBindMatrices has type {binds.get('type')!r}, expected MAT4")
                elif not is_count(binds.get("count")) or binds["count"] < len(joints):
                    self.error(f"skins[{i}] has fewer bind matrices than joints")
                if binds.get("componentType") != FLOAT or binds.get("normalized", False) is not False:
                    self.error(
                        f"skins[{i}].inverseBindMatrices expected FLOAT ({FLOAT}) without normalization"
                    )
                    if binds.get("normalized", False) is not False:
                        self.normalized_errors_reported.add(ibm_acc)

    def check_accessor_normalized(self):
        for i, accessor in enumerate(self.accessors):
            if i in self.normalized_errors_reported:
                continue
            if (accessor.get("normalized", False) is True
                    and accessor.get("componentType") in NON_NORMALIZED_COMPONENT_TYPES):
                self.error(
                    f"accessors[{i}].normalized cannot be true for componentType {accessor.get('componentType')!r}"
                )

    def check_materials(self):
        if not self.materials:
            self.error("The file has no materials")
        for i, material in enumerate(self.materials):
            pbr = material.get("pbrMetallicRoughness", {})
            if not isinstance(pbr, dict):
                self.error(f"materials[{i}].pbrMetallicRoughness is not an object")
                pbr = {}
            for owner, key, width in ((pbr, "baseColorFactor", 4), (material, "emissiveFactor", 3)):
                value = owner.get(key)
                if value is not None and not (isinstance(value, list) and len(value) == width
                                              and all(is_number(v) and 0 <= v <= 1 for v in value)):
                    self.error(f"materials[{i}].{key} is not {width} numbers from 0 to 1")
            for key in ("metallicFactor", "roughnessFactor"):
                value = pbr.get(key, 1)
                if not is_number(value) or not 0 <= value <= 1:
                    self.error(f"materials[{i}].{key} is not from 0 to 1")
            for owner, key in ((pbr, "baseColorTexture"), (pbr, "metallicRoughnessTexture"),
                               (material, "normalTexture"), (material, "occlusionTexture"),
                               (material, "emissiveTexture")):
                if key in owner:
                    info = owner[key]
                    self.index(info.get("index") if isinstance(info, dict) else info,
                               self.textures, f"materials[{i}].{key}")

    def check_images(self):
        for i, texture in enumerate(self.textures):
            if "source" in texture:
                self.index(texture["source"], self.images, f"textures[{i}].source")
            if "sampler" in texture:
                self.index(texture["sampler"], self.samplers, f"textures[{i}].sampler")
        for i, image in enumerate(self.images):
            if "bufferView" in image:
                self.index(image["bufferView"], self.bufferViews, f"images[{i}].bufferView")
                if image.get("mimeType") not in ("image/png", "image/jpeg"):
                    self.error(f"images[{i}].mimeType is {image.get('mimeType')!r}")
            elif not isinstance(image.get("uri"), str):
                self.error(f"images[{i}] has no data")
            elif self.embedded and not image["uri"].startswith("data:"):
                self.error(f"images[{i}] points outside the file")
            elif not self.embedded and not image["uri"].startswith("data:") and not is_safe_relative_uri(image["uri"]):
                self.error(f"images[{i}].uri escapes the asset directory")

    def check_animations(self):
        for i, animation in enumerate(self.animations):
            samplers = animation.get("samplers")
            for sampler in samplers if isinstance(samplers, list) else []:
                for key in ("input", "output"):
                    value = sampler.get(key) if isinstance(sampler, dict) else None
                    self.index(value, self.accessors, f"animations[{i}] {key}")

    def declares_vrm(self):
        """A VRM declaration in any supported container must be complete."""
        declared = False
        for key in ("extensionsUsed", "extensionsRequired"):
            names = self.document.get(key, [])
            if (not isinstance(names, list) or not all(isinstance(n, str) and n for n in names)
                    or len(set(names)) != len(names)):
                self.error(f"{key} must be an array of distinct extension names")
            elif "VRMC_vrm" in names:
                declared = True
        extensions = self.document.get("extensions", {})
        if not isinstance(extensions, dict):
            self.error("extensions must be an object")
            return declared
        return declared or "VRMC_vrm" in extensions

    def check_vrm(self):
        extensions = self.document.get("extensions")
        vrm = extensions.get("VRMC_vrm") if isinstance(extensions, dict) else None
        if not isinstance(vrm, dict):
            self.error("VRMC_vrm is missing, so this is not VRM 1.0")
            return
        if vrm.get("specVersion") != "1.0":
            self.error(f"VRMC_vrm.specVersion is {vrm.get('specVersion')!r}, expected '1.0'")
        for key in ("meta", "humanoid", "firstPerson", "lookAt", "expressions"):
            if key in vrm and not isinstance(vrm[key], dict):
                self.error(f"VRMC_vrm.{key} must be an object")
        used = self.document.get("extensionsUsed")
        if not isinstance(used, list) or "VRMC_vrm" not in used:
            self.error("extensionsUsed does not list VRMC_vrm")
        if not self.skins:
            self.error("The avatar has no skin")
        meta = vrm.get("meta")
        self.check_meta(meta if isinstance(meta, dict) else {})
        humanoid = vrm.get("humanoid")
        bones = humanoid.get("humanBones") if isinstance(humanoid, dict) else None
        bones = bones if isinstance(bones, dict) else {}
        missing = [bone for bone in REQUIRED_BONES if bone not in bones]
        if missing:
            self.error(f"Required humanoid bones are missing: {', '.join(missing)}")
        targets = []
        for name, bone in bones.items():
            node = bone.get("node") if isinstance(bone, dict) else None
            if self.index(node, self.nodes, f"humanBones.{name}"):
                targets.append(node)
        if len(set(targets)) != len(targets):
            self.error("Two humanoid bones share a node")
        for key, check in (("firstPerson", self.check_first_person), ("lookAt", self.check_look_at),
                           ("expressions", self.check_expressions)):
            if isinstance(vrm.get(key), dict):
                check(vrm[key])

    def check_spring_bone_if_present(self):
        extensions = self.document.get("extensions")
        if not isinstance(extensions, dict) or "VRMC_springBone" not in extensions:
            return
        self.check_spring_bone(extensions["VRMC_springBone"])

    def check_spring_bone(self, section):
        where = "VRMC_springBone"
        if not isinstance(section, dict):
            self.error(f"{where} must be an object")
            return
        if section.get("specVersion") != "1.0":
            self.error(f"{where}.specVersion is {section.get('specVersion')!r}, expected '1.0'")
        used = self.document.get("extensionsUsed")
        if not isinstance(used, list) or "VRMC_springBone" not in used:
            self.error("extensionsUsed does not list VRMC_springBone")

        colliders = section.get("colliders", [])
        if not isinstance(colliders, list):
            self.error(f"{where}.colliders must be an array")
            colliders = []
        for i, collider in enumerate(colliders):
            path = f"{where}.colliders[{i}]"
            if not isinstance(collider, dict):
                self.error(f"{path} must be an object")
                continue
            self.index(collider.get("node"), self.nodes, f"{path}.node")
            shape = collider.get("shape")
            if not isinstance(shape, dict):
                self.error(f"{path}.shape must be an object")
                continue
            has_sphere = "sphere" in shape
            has_capsule = "capsule" in shape
            if has_sphere == has_capsule:
                self.error(f"{path}.shape must define exactly one of sphere or capsule")
                continue
            if has_sphere:
                sphere = shape["sphere"]
                if not isinstance(sphere, dict):
                    self.error(f"{path}.shape.sphere must be an object")
                else:
                    if "offset" in sphere:
                        self.vrm_vector(sphere["offset"], 3, f"{path}.shape.sphere.offset")
                    if "radius" in sphere:
                        radius = sphere["radius"]
                        if not is_number(radius) or radius < 0:
                            self.error(f"{path}.shape.sphere.radius must be a non-negative finite number")
            else:
                capsule = shape["capsule"]
                if not isinstance(capsule, dict):
                    self.error(f"{path}.shape.capsule must be an object")
                else:
                    if "offset" in capsule:
                        self.vrm_vector(capsule["offset"], 3, f"{path}.shape.capsule.offset")
                    if "tail" in capsule:
                        self.vrm_vector(capsule["tail"], 3, f"{path}.shape.capsule.tail")
                    if "radius" in capsule:
                        radius = capsule["radius"]
                        if not is_number(radius) or radius < 0:
                            self.error(f"{path}.shape.capsule.radius must be a non-negative finite number")

        collider_groups = section.get("colliderGroups", [])
        if not isinstance(collider_groups, list):
            self.error(f"{where}.colliderGroups must be an array")
            collider_groups = []
        for i, group in enumerate(collider_groups):
            path = f"{where}.colliderGroups[{i}]"
            if not isinstance(group, dict):
                self.error(f"{path} must be an object")
                continue
            members = group.get("colliders", [])
            if not isinstance(members, list):
                self.error(f"{path}.colliders must be an array")
                continue
            for member in members:
                self.index(member, colliders, f"{path}.colliders")

        springs = section.get("springs", [])
        if not isinstance(springs, list):
            self.error(f"{where}.springs must be an array")
            springs = []
        for i, spring in enumerate(springs):
            path = f"{where}.springs[{i}]"
            if not isinstance(spring, dict):
                self.error(f"{path} must be an object")
                continue
            if "center" in spring:
                self.index(spring["center"], self.nodes, f"{path}.center")
            groups = spring.get("colliderGroups", [])
            if not isinstance(groups, list):
                self.error(f"{path}.colliderGroups must be an array")
            else:
                for group_index in groups:
                    self.index(group_index, collider_groups, f"{path}.colliderGroups")
            joints = spring.get("joints")
            if not isinstance(joints, list) or not joints:
                self.error(f"{path}.joints must be a non-empty array")
                continue
            for j, joint in enumerate(joints):
                jpath = f"{path}.joints[{j}]"
                if not isinstance(joint, dict):
                    self.error(f"{jpath} must be an object")
                    continue
                self.index(joint.get("node"), self.nodes, f"{jpath}.node")
                for field in ("hitRadius", "stiffness", "gravityPower"):
                    if field in joint:
                        val = joint[field]
                        if not is_number(val) or val < 0:
                            self.error(f"{jpath}.{field} must be a non-negative finite number")
                if "dragForce" in joint:
                    drag = joint["dragForce"]
                    if not is_number(drag) or not 0 <= drag <= 1:
                        self.error(f"{jpath}.dragForce must be from 0 to 1")
                if "gravityDir" in joint:
                    self.vrm_vector(joint["gravityDir"], 3, f"{jpath}.gravityDir")

    def vrm_rows(self, section, key, where):
        rows = section.get(key, [])
        if not isinstance(rows, list):
            self.error(f"{where}.{key} must be an array")
            return
        for i, row in enumerate(rows):
            path = f"{where}.{key}[{i}]"
            if not isinstance(row, dict):
                self.error(f"{path} must be an object")
            else:
                yield path, row

    def vrm_vector(self, value, width, where):
        if not (isinstance(value, list) and len(value) == width and all(map(is_number, value))):
            self.error(f"{where} must contain {width} finite numbers")

    def vrm_mesh(self, node, where):
        if self.index(node, self.nodes, f"{where}.node"):
            mesh = self.nodes[node].get("mesh")
            if self.index(mesh, self.meshes, f"{where}.node.mesh"):
                return self.meshes[mesh]

    def check_first_person(self, section):
        for path, row in self.vrm_rows(section, "meshAnnotations", "VRMC_vrm.firstPerson"):
            self.vrm_mesh(row.get("node"), path)
            if row.get("type") not in ("auto", "both", "thirdPersonOnly", "firstPersonOnly"):
                self.error(f"{path}.type is invalid")

    def check_look_at(self, section):
        where = "VRMC_vrm.lookAt"
        if "type" in section and section["type"] not in ("bone", "expression"):
            self.error(f"{where}.type is invalid")
        if "offsetFromHeadBone" in section:
            self.vrm_vector(section["offsetFromHeadBone"], 3, f"{where}.offsetFromHeadBone")
        for key in ("rangeMapHorizontalInner", "rangeMapHorizontalOuter",
                    "rangeMapVerticalDown", "rangeMapVerticalUp"):
            if key not in section:
                continue
            mapping = section[key]
            if not isinstance(mapping, dict):
                self.error(f"{where}.{key} must be an object")
                continue
            for field in ("inputMaxValue", "outputScale"):
                if field in mapping and not is_number(mapping[field]):
                    self.error(f"{where}.{key}.{field} must be a finite number")

    def check_expressions(self, section):
        for group in ("preset", "custom"):
            entries = section.get(group, {})
            where = f"VRMC_vrm.expressions.{group}"
            if not isinstance(entries, dict):
                self.error(f"{where} must be an object")
                continue
            for name, expression in entries.items():
                if not isinstance(expression, dict):
                    self.error(f"{where}.{name} must be an object")
                else:
                    self.check_expression(expression, f"{where}.{name}")

    def check_expression(self, expression, where):
        if "isBinary" in expression and type(expression["isBinary"]) is not bool:
            self.error(f"{where}.isBinary must be a boolean")
        for key in ("overrideBlink", "overrideLookAt", "overrideMouth"):
            if key in expression and expression[key] not in ("none", "block", "blend"):
                self.error(f"{where}.{key} is invalid")
        for path, bind in self.vrm_rows(expression, "morphTargetBinds", where):
            weight = bind.get("weight")
            if not is_number(weight) or not 0 <= weight <= 1:
                self.error(f"{path}.weight must be from 0 to 1")
            mesh = self.vrm_mesh(bind.get("node"), path)
            if mesh is None:
                continue
            primitives = mesh.get("primitives")
            if not isinstance(primitives, list):
                continue  # check_meshes reports malformed primitives
            for primitive in primitives:
                targets = primitive.get("targets") if isinstance(primitive, dict) else None
                if not self.index(bind.get("index"), targets if isinstance(targets, list) else [],
                                  f"{path}.index"):
                    break
        for path, bind in self.vrm_rows(expression, "materialColorBinds", where):
            self.index(bind.get("material"), self.materials, f"{path}.material")
            if bind.get("type") not in ("color", "emissionColor", "shadeColor", "matcapColor",
                                        "rimColor", "outlineColor"):
                self.error(f"{path}.type is invalid")
            self.vrm_vector(bind.get("targetValue"), 4, f"{path}.targetValue")
        for path, bind in self.vrm_rows(expression, "textureTransformBinds", where):
            self.index(bind.get("material"), self.materials, f"{path}.material")
            for key in ("scale", "offset"):
                if key in bind:
                    self.vrm_vector(bind[key], 2, f"{path}.{key}")

    def check_meta(self, meta):
        if "thumbnailImage" in meta:
            self.index(meta["thumbnailImage"], self.images, "VRM meta.thumbnailImage")
        for key in ("name", "licenseUrl"):
            if not isinstance(meta.get(key), str) or not meta[key].strip():
                self.error(f"VRM meta.{key} is missing")
        authors = meta.get("authors")
        if not (isinstance(authors, list) and authors
                and all(isinstance(a, str) and a.strip() for a in authors)):
            self.error("VRM meta.authors is missing")
        if isinstance(meta.get("licenseUrl"), str) and meta["licenseUrl"] != VRM_LICENSE_URL:
            self.error(f"VRM meta.licenseUrl is not {VRM_LICENSE_URL}")
        absent = []
        for key, allowed in PERMISSIONS.items():
            if key not in meta:
                absent.append(key)
            elif type(meta[key]) not in (str, bool) or meta[key] not in allowed:
                self.error(f"VRM meta.{key} is {meta[key]!r}")
        if absent:
            self.warnings.append("VRM meta leaves permissions at their restrictive defaults: " + ", ".join(absent))

    def soft_masks(self):
        found = set()
        for mesh in self.meshes:
            primitives = mesh.get("primitives")
            for primitive in primitives if isinstance(primitives, list) else []:
                attributes = primitive.get("attributes") if isinstance(primitive, dict) else None
                if isinstance(attributes, dict):
                    found.update(name for name in attributes if name.startswith("_SOFT_"))
        unknown = sorted(found - set(SOFT_MASKS))
        if unknown:
            self.error(f"Unknown soft-tissue masks: {', '.join(unknown)}")
        present = [name for name in SOFT_MASKS if name in found]
        if present and len(present) < len(SOFT_MASKS):
            self.warnings.append("Some soft-tissue masks are missing: "
                                 + ", ".join(name for name in SOFT_MASKS if name not in found))
        return present


def check_file(path, max_bytes=MAX_FILE_BYTES, require_soft_masks=False,
               avatar_tier=DEFAULT_AVATAR_BUDGET_TIER, enforce_avatar_budget=False):
    """Built-in checks for one file. Opens it read-only."""
    report = {"path": str(path), "errors": [], "warnings": [], "counts": {}, "soft_masks": []}
    suffix = path.suffix.lower()
    try:
        if suffix not in SUFFIXES:
            raise Broken("Expected a .glb, .gltf or .vrm file")
        with path.open("rb") as source:
            data = source.read(max_bytes + 1)
        if len(data) > max_bytes:
            raise Broken(f"File exceeds {max_bytes} bytes")
        report["bytes"] = len(data)
        document, binary = (parse_json(data), None) if suffix == ".gltf" else split_glb(data)
        checker = Checker(document, binary, suffix != ".gltf")
        checker.run()
        is_avatar = checker.declares_vrm() or suffix == ".vrm"
        if is_avatar:
            checker.check_vrm()
        report["soft_masks"] = checker.soft_masks()
        if require_soft_masks and len(report["soft_masks"]) < len(SOFT_MASKS):
            checker.error("The nine soft-tissue masks are required")
        budget = evaluate_avatar_budget(checker.triangles, tier=avatar_tier, is_avatar=is_avatar)
        report["avatar_budget"] = budget
        if enforce_avatar_budget and budget["applicable"]:
            if budget["status"] == "fail":
                checker.error(f"Avatar triangle budget ({avatar_tier}): {budget['message']}")
            elif budget["status"] == "warn":
                checker.warnings.append(f"Avatar triangle budget ({avatar_tier}): {budget['message']}")
        report["errors"], report["warnings"] = checker.errors, checker.warnings
        report["counts"] = {key: len(getattr(checker, key)) for key in
                            ("nodes", "meshes", "skins", "materials", "textures", "accessors")}
        report["counts"]["triangles"] = checker.triangles
    except (OSError, Broken) as error:
        report["errors"].append(str(error))
    return report


def find_validator(spec):
    """An installed validator. A bare name never resolves to the current folder."""
    return resolve_non_cwd_binary(spec)


def run_validator(binary, path):
    """Error and warning counts from Khronos glTF-Validator."""
    try:
        with TemporaryDirectory() as folder:
            target = path.resolve()
            if path.suffix.lower() == ".vrm":  # it refuses the extension, not the GLB data
                target = Path(folder) / "avatar.glb"
                shutil.copyfile(path, target)
            result = subprocess.run([str(binary), "--stdout", str(target)], capture_output=True,
                                    encoding="utf-8", errors="replace", timeout=TIMEOUT_SECONDS)
        parsed = parse_json(result.stdout.encode("utf-8"))
        issues = parsed["issues"]
        if not isinstance(issues, dict):
            raise ValueError("issues is not an object")
        counts = {"errors": issues["numErrors"], "warnings": issues["numWarnings"]}
        if not all(map(is_count, counts.values())):
            raise ValueError("invalid issue counts")
        messages = issues.get("messages", [])
        if not isinstance(messages, list):
            raise ValueError("messages is not an array")
        codes = Counter(row["code"] for row in messages if isinstance(row, dict) and row.get("severity") == 0)
        if result.returncode and not counts["errors"]:
            raise ValueError(f"exit code {result.returncode} without an error in the report")
        counts["error_codes"] = dict(sorted(codes.items()))
    except subprocess.TimeoutExpired:
        return {"failure": f"timed out after {TIMEOUT_SECONDS}s"}
    except (OSError, ValueError, KeyError, TypeError) as error:
        return {"failure": f"no usable report: {error}"}
    return counts


def show(text, stream=None):
    stream = stream or sys.stdout
    encoding = getattr(stream, "encoding", None) or "utf-8"
    stream.write(text.encode(encoding, "backslashreplace").decode(encoding) + "\n")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("paths", nargs="+", type=Path, help=".glb, .gltf or .vrm files")
    parser.add_argument("--gltf-validator", default="gltf_validator", metavar="PATH",
                        help="Khronos executable, found on PATH by default")
    parser.add_argument("--require-gltf-validator", action="store_true", help="exit 2 if it is not installed")
    parser.add_argument("--max-bytes", type=int, default=MAX_FILE_BYTES)
    parser.add_argument("--require-soft-masks", action="store_true", help="fail without all nine _SOFT_* masks")
    parser.add_argument("--avatar-tier", choices=tuple(AVATAR_TRIANGLE_BUDGETS),
                        default=DEFAULT_AVATAR_BUDGET_TIER,
                        help="avatar triangle-budget tier for --budget-report / --enforce-avatar-budget. "
                             "lod1_mid and lod2_far compare against the inspected file's full "
                             "triangle count, because runtime LODs are generated in-engine")
    parser.add_argument("--budget-report", action="store_true",
                        help="print per-file avatar triangle-budget summary and include policy in --json-out")
    parser.add_argument("--enforce-avatar-budget", action="store_true",
                        help="warn/fail VRM avatars exceeding the selected --avatar-tier triangle budget")
    parser.add_argument("--warnings-as-errors", action="store_true")
    parser.add_argument("--json-out", type=Path, help="new report file, never overwritten")
    args = parser.parse_args(argv)
    if args.max_bytes < 1:
        parser.error("--max-bytes must be positive")
    if args.json_out and args.json_out.suffix.lower() in SUFFIXES:
        parser.error("--json-out must not name an asset")
    binary = find_validator(args.gltf_validator)
    if not binary and args.require_gltf_validator:
        show(VALIDATOR_HINT, sys.stderr)
        return 2
    reports = []
    tool_failed = False
    for path in args.paths:
        report = check_file(
            path,
            args.max_bytes,
            args.require_soft_masks,
            avatar_tier=args.avatar_tier,
            enforce_avatar_budget=args.enforce_avatar_budget,
        )
        report["khronos"] = run_validator(binary, path) if binary and "bytes" in report else None
        khronos = report["khronos"] or {}
        tool_failed |= "failure" in khronos
        warned = report["warnings"] or khronos.get("warnings")
        failed = report["errors"] or khronos.get("errors") or (args.warnings_as_errors and warned)
        report["status"] = "fail" if failed else "warn" if warned else "pass"
        reports.append(report)
        counts = " ".join(f"{key}={value}" for key, value in report["counts"].items())
        show(f"{report['status'].upper()} {path} {counts} soft_masks={len(report['soft_masks'])}/{len(SOFT_MASKS)}")
        if (args.budget_report or args.enforce_avatar_budget) and "avatar_budget" in report:
            show("  " + format_budget_line(report["avatar_budget"]))
        for name in ("errors", "warnings"):
            for text in report[name]:
                show(f"  {name[:-1]}: {text}")
        if khronos:
            show("  glTF-Validator: " + (khronos.get("failure")
                                         or f"{khronos['errors']} errors, {khronos['warnings']} warnings"))
            for code, count in khronos.get("error_codes", {}).items():
                show(f"    {code}: {count}")
    if not binary:
        show("glTF-Validator: skipped. " + VALIDATOR_HINT)
    if args.json_out:
        payload = {"khronos_installed": bool(binary), "files": reports}
        if args.budget_report or args.enforce_avatar_budget:
            payload["avatar_budget_policy"] = AVATAR_TRIANGLE_BUDGETS
            payload["avatar_budget_tier"] = args.avatar_tier
        try:
            with args.json_out.open("x", encoding="utf-8", newline="\n") as output:
                json.dump(payload, output, indent=2)
                output.write("\n")
        except OSError as error:
            show(str(error), sys.stderr)
            return 2
    return 2 if tool_failed else int(any(report["status"] == "fail" for report in reports))


if __name__ == "__main__":
    sys.exit(main())
