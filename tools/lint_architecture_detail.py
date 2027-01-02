#!/usr/bin/env python3
"""Clean-room gray-clay prop & architecture detail linter for glTF/GLB/VRM assets.

Read-only structural QA checker using Python's standard library only. Never
writes or modifies input assets. Reports actionable findings in human-readable
text or JSON on:

- Base grounding: world-space min.y resting near 0.0 m (flags floating > 5 mm
  or deeply sunk < -20 mm).
- Silhouette & proportion richness: bounding-box aspect ratios, triangle
  density per square metre, degenerate zero-area triangles, and non-unit
  normals.
- Material & LOD hygiene: PBR metallic/roughness factor ranges, flat untextured
  plastic defaults (roughness == 0.5, metallic == 0.0 without an ORM map), and
  optional in-file or external LOD triangle reduction ratios.

Usage:
    python -I -B tools/lint_architecture_detail.py prop.glb
    python -I -B tools/lint_architecture_detail.py --format json prop.glb
    python -I -B tools/lint_architecture_detail.py prop_lod0.glb --lod prop_lod1.glb
"""

from __future__ import annotations

import argparse
from array import array
import base64
from dataclasses import dataclass
import json
import math
from pathlib import Path
import re
import sys
from typing import Any
from urllib.parse import unquote

_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)
    try:
        import validate_props as _vp
    finally:
        sys.path.remove(_TOOLS_DIR)
else:
    import validate_props as _vp

# Container and glTF 2.0 protocol constants.
SUPPORTED_SUFFIXES = frozenset({".glb", ".gltf", ".vrm"})
MAX_FILE_BYTES = _vp.MAX_FILE_BYTES
MAX_SCENE_NODE_VISITS = 100_000
FLOAT_COMPONENT_TYPE = _vp.FLOAT
INDEX_COMPONENTS: dict[int, tuple[str, int]] = {
    5121: ("B", 1),  # UNSIGNED_BYTE
    5123: ("H", 2),  # UNSIGNED_SHORT
    5125: ("I", 4),  # UNSIGNED_INT
}
PRIMITIVE_MODE_TRIANGLES = 4
PRIMITIVE_MODE_TRIANGLE_STRIP = 5
PRIMITIVE_MODE_TRIANGLE_FAN = 6

# Base grounding thresholds (glTF linear unit is metres; 1 m = 1000 mm).
MM_PER_M = 1000.0
DEFAULT_GROUND_FLOAT_MAX_MM = 5.0
DEFAULT_GROUND_SINK_MAX_MM = 20.0
FLOAT32_GROUND_EPSILON_M = 1e-6  # 0.001 mm guard for IEEE-754 float32 rounding

# Silhouette & geometry thresholds.
DEGENERATE_TRIANGLE_AREA_EPSILON_M2 = 1e-10  # 0.0001 mm^2
MIN_BOUNDING_EXTENT_M = 1e-4  # 0.1 mm
DEFAULT_MAX_ASPECT_RATIO = 25.0
DEFAULT_MIN_TRIANGLES_PER_M2 = 2.0
DEFAULT_MAX_TRIANGLES_PER_M2 = 50_000.0
NORMAL_UNIT_TOLERANCE = _vp.UNIT_TOLERANCE  # 1e-2

# Material hygiene constants.
FLAT_PLASTIC_ROUGHNESS = 0.5
FLAT_PLASTIC_METALLIC = 0.0
FLAT_PLASTIC_TOLERANCE = 1e-3

# LOD chain hygiene ratios (next_triangles / prev_triangles).
DEFAULT_LOD_MAX_RETENTION_RATIO = 0.60  # expects >= 40% reduction per LOD step
DEFAULT_LOD_MIN_RETENTION_RATIO = 0.05  # flags > 95% single-step collapse
LOD_NAME_RE = re.compile(r"^(?:(?P<base>.+?)[_.-])?lod(?P<tier>\d+)$", re.IGNORECASE)

IDENTITY_MATRIX_4X4: tuple[float, ...] = (
    1.0, 0.0, 0.0, 0.0,
    0.0, 1.0, 0.0, 0.0,
    0.0, 0.0, 1.0, 0.0,
    0.0, 0.0, 0.0, 1.0,
)

# Write-like flags explicitly refused to keep the linter strictly read-only.
REFUSED_WRITE_FLAGS = frozenset({
    "-o", "--out", "--output", "--write", "--export", "--save", "--fix",
    "--in-place", "--overwrite",
})


@dataclass(frozen=True)
class LintThresholds:
    """Configurable QA thresholds with explicit physical units."""

    max_float_mm: float = DEFAULT_GROUND_FLOAT_MAX_MM
    max_sink_mm: float = DEFAULT_GROUND_SINK_MAX_MM
    max_aspect_ratio: float = DEFAULT_MAX_ASPECT_RATIO
    min_tris_per_m2: float = DEFAULT_MIN_TRIANGLES_PER_M2
    max_tris_per_m2: float = DEFAULT_MAX_TRIANGLES_PER_M2
    lod_max_retention_ratio: float = DEFAULT_LOD_MAX_RETENTION_RATIO
    lod_min_retention_ratio: float = DEFAULT_LOD_MIN_RETENTION_RATIO


class ContainerError(ValueError):
    """Raised when a glTF/GLB container cannot be safely decoded."""


def _finding(
    code: str,
    severity: str,
    category: str,
    location: str,
    message: str,
    suggestion: str,
) -> dict[str, str]:
    return {
        "code": code,
        "severity": severity,
        "category": category,
        "location": location,
        "message": message,
        "suggestion": suggestion,
    }


def _matmul4_col(a: tuple[float, ...], b: tuple[float, ...]) -> tuple[float, ...]:
    """Multiply two column-major 4x4 matrices (glTF 2.0 convention)."""
    out = [0.0] * 16
    for col in range(4):
        b0 = b[col * 4]
        b1 = b[col * 4 + 1]
        b2 = b[col * 4 + 2]
        b3 = b[col * 4 + 3]
        for row in range(4):
            out[col * 4 + row] = (
                a[row] * b0
                + a[4 + row] * b1
                + a[8 + row] * b2
                + a[12 + row] * b3
            )
    return tuple(out)


def _node_local_matrix(node: dict[str, Any], where: str) -> tuple[float, ...]:
    """Compute a node's column-major 4x4 local transform matrix."""
    if "matrix" in node:
        mat = node["matrix"]
        if not (isinstance(mat, list) and len(mat) == 16 and all(_vp.is_number(v) for v in mat)):
            raise ContainerError(f"{where}.matrix must be 16 finite numbers")
        if any(k in node for k in ("translation", "rotation", "scale")):
            raise ContainerError(f"{where} has both matrix and TRS properties")
        return tuple(float(v) for v in mat)

    t = node.get("translation", (0.0, 0.0, 0.0))
    r = node.get("rotation", (0.0, 0.0, 0.0, 1.0))
    s = node.get("scale", (1.0, 1.0, 1.0))

    if not (isinstance(t, (list, tuple)) and len(t) == 3 and all(_vp.is_number(v) for v in t)):
        raise ContainerError(f"{where}.translation must be 3 finite numbers")
    if not (isinstance(r, (list, tuple)) and len(r) == 4 and all(_vp.is_number(v) for v in r)):
        raise ContainerError(f"{where}.rotation must be 4 finite numbers")
    if not (isinstance(s, (list, tuple)) and len(s) == 3 and all(_vp.is_number(v) for v in s)):
        raise ContainerError(f"{where}.scale must be 3 finite numbers")

    if (
        tuple(float(v) for v in t) == (0.0, 0.0, 0.0)
        and tuple(float(v) for v in r) == (0.0, 0.0, 0.0, 1.0)
        and tuple(float(v) for v in s) == (1.0, 1.0, 1.0)
    ):
        return IDENTITY_MATRIX_4X4

    qx, qy, qz, qw = (float(v) for v in r)
    qlen = math.hypot(qx, qy, qz, qw)
    if qlen == 0.0:
        raise ContainerError(f"{where}.rotation has zero length")
    qx, qy, qz, qw = qx / qlen, qy / qlen, qz / qlen, qw / qlen

    sx, sy, sz = float(s[0]), float(s[1]), float(s[2])
    tx, ty, tz = float(t[0]), float(t[1]), float(t[2])

    r00 = 1.0 - 2.0 * (qy * qy + qz * qz)
    r10 = 2.0 * (qx * qy + qz * qw)
    r20 = 2.0 * (qx * qz - qy * qw)

    r01 = 2.0 * (qx * qy - qz * qw)
    r11 = 1.0 - 2.0 * (qx * qx + qz * qz)
    r21 = 2.0 * (qy * qz + qx * qw)

    r02 = 2.0 * (qx * qz + qy * qw)
    r12 = 2.0 * (qy * qz - qx * qw)
    r22 = 1.0 - 2.0 * (qx * qx + qy * qy)

    return (
        r00 * sx, r10 * sx, r20 * sx, 0.0,
        r01 * sy, r11 * sy, r21 * sy, 0.0,
        r02 * sz, r12 * sz, r22 * sz, 0.0,
        tx, ty, tz, 1.0,
    )


def _load_gltf_buffers(
    document: dict[str, Any],
    embedded_bin: memoryview | None,
    source_path: Path,
    embedded_container: bool,
    max_bytes: int,
) -> list[memoryview]:
    """Resolve glTF buffer byte views without allowing directory traversal."""
    buffers_raw = document.get("buffers", [])
    if not isinstance(buffers_raw, list):
        raise ContainerError("buffers is not an array")

    base_dir = source_path.parent.resolve()
    resolved: list[memoryview] = []
    for i, buf in enumerate(buffers_raw):
        if not isinstance(buf, dict):
            raise ContainerError(f"buffers[{i}] is not an object")
        byte_length = buf.get("byteLength")
        if not _vp.is_count(byte_length) or byte_length == 0:
            raise ContainerError(f"buffers[{i}].byteLength is invalid: {byte_length!r}")

        uri = buf.get("uri")
        if uri is None:
            if i != 0 or embedded_bin is None:
                raise ContainerError(f"buffers[{i}] has no uri and no GLB BIN chunk")
            if len(embedded_bin) < byte_length or len(embedded_bin) > byte_length + 3:
                raise ContainerError(
                    f"buffers[0].byteLength is {byte_length}, but BIN chunk has {len(embedded_bin)} bytes"
                )
            resolved.append(embedded_bin[:byte_length])
            continue

        if not isinstance(uri, str) or not uri:
            raise ContainerError(f"buffers[{i}].uri must be a non-empty string")
        if embedded_container:
            raise ContainerError(f"buffers[{i}] uses external uri inside a binary GLB/VRM container")

        if uri.startswith("data:"):
            comma = uri.find(",")
            if comma < 0 or ";base64" not in uri[:comma].lower():
                raise ContainerError(f"buffers[{i}] data URI is not base64-encoded")
            payload = uri[comma + 1 :]
            if len(payload) > (max_bytes * 4) // 3 + 16:
                raise ContainerError(f"buffers[{i}] data URI exceeds {max_bytes} bytes")
            try:
                raw = base64.b64decode(payload, validate=True)
            except ValueError as exc:
                raise ContainerError(f"buffers[{i}] has invalid base64 data: {exc}") from exc
            if len(raw) < byte_length:
                raise ContainerError(
                    f"buffers[{i}] decoded {len(raw)} bytes, fewer than byteLength {byte_length}"
                )
            resolved.append(memoryview(raw)[:byte_length])
            continue

        if "://" in uri:
            raise ContainerError(f"buffers[{i}] uses an unsupported URI scheme")
        decoded_uri = unquote(uri)
        if "\x00" in decoded_uri:
            raise ContainerError(f"buffers[{i}] uri contains a NUL byte")
        try:
            rel_path = Path(decoded_uri)
            if rel_path.is_absolute():
                raise ContainerError(f"buffers[{i}] uri must be relative, not absolute")
            candidate = (base_dir / rel_path).resolve()
            candidate.relative_to(base_dir)
            exists_file = candidate.is_file()
        except ContainerError:
            raise
        except (OSError, ValueError) as exc:
            raise ContainerError(f"buffers[{i}] uri is invalid or escapes the asset directory") from exc
        if not exists_file:
            raise ContainerError(f"buffers[{i}] external file not found: {uri}")
        try:
            with candidate.open("rb") as handle:
                raw = handle.read(max_bytes + 1)
        except OSError as exc:
            raise ContainerError(f"buffers[{i}] external file could not be read: {exc}") from exc
        if len(raw) > max_bytes:
            raise ContainerError(f"buffers[{i}] external file exceeds {max_bytes} bytes")
        if len(raw) < byte_length:
            raise ContainerError(
                f"buffers[{i}] external file has {len(raw)} bytes, fewer than byteLength {byte_length}"
            )
        resolved.append(memoryview(raw)[:byte_length])

    return resolved


def _read_accessor(
    document: dict[str, Any],
    buffers: list[memoryview],
    accessor_index: Any,
    allowed_components: dict[int, tuple[str, int]],
    expected_type: str,
    where: str,
    *,
    max_bytes: int = MAX_FILE_BYTES,
    expanded_state: list[int] | None = None,
) -> array:
    """Decode one glTF accessor into a native-endian Python array."""
    accessors = document.get("accessors", [])
    views = document.get("bufferViews", [])
    if not isinstance(accessors, list) or not isinstance(views, list):
        raise ContainerError("accessors or bufferViews is not an array")
    if type(accessor_index) is not int or not (0 <= accessor_index < len(accessors)):
        raise ContainerError(f"{where} references invalid accessor {accessor_index!r}")

    acc = accessors[accessor_index]
    if not isinstance(acc, dict):
        raise ContainerError(f"accessors[{accessor_index}] is not an object")

    kind = acc.get("type")
    comp = acc.get("componentType")
    count = acc.get("count")
    if kind != expected_type or type(comp) is not int or comp not in allowed_components:
        raise ContainerError(
            f"accessors[{accessor_index}] ({where}) has type={kind!r}, componentType={comp!r}; "
            f"expected {expected_type}"
        )
    if not _vp.is_count(count) or count == 0:
        raise ContainerError(f"accessors[{accessor_index}] ({where}) has invalid count {count!r}")

    code, comp_size = allowed_components[comp]
    width = _vp.WIDTHS[expected_type]
    elem_bytes = width * comp_size
    needed_bytes = count * elem_bytes
    has_buffer_view = "bufferView" in acc
    has_sparse = "sparse" in acc

    if expanded_state is not None:
        if expanded_state[0] + needed_bytes > max_bytes:
            raise ContainerError(
                f"accessors[{accessor_index}] ({where}) exceeds expanded byte limit of {max_bytes} bytes"
            )
        expanded_state[0] += needed_bytes
    elif needed_bytes > max_bytes:
        raise ContainerError(
            f"accessors[{accessor_index}] ({where}) exceeds expanded byte limit of {max_bytes} bytes"
        )

    if has_buffer_view:
        view_index = acc["bufferView"]
        if type(view_index) is not int or not (0 <= view_index < len(views)):
            raise ContainerError(f"accessors[{accessor_index}].bufferView is out of range")
        view = views[view_index]
        if not isinstance(view, dict):
            raise ContainerError(f"bufferViews[{view_index}] is not an object")
        buf_index = view.get("buffer")
        if type(buf_index) is not int or not (0 <= buf_index < len(buffers)):
            raise ContainerError(f"bufferViews[{view_index}].buffer is out of range")
        view_offset = view.get("byteOffset", 0)
        view_length = view.get("byteLength")
        acc_offset = acc.get("byteOffset", 0)
        stride = view.get("byteStride", elem_bytes)
        if not all(_vp.is_count(v) for v in (view_offset, view_length, acc_offset, stride)):
            raise ContainerError(f"accessors[{accessor_index}] has invalid byte offset/length/stride")
        if stride < elem_bytes:
            raise ContainerError(f"accessors[{accessor_index}] byteStride {stride} < element size {elem_bytes}")
        if (view_offset + acc_offset) % comp_size != 0:
            raise ContainerError(f"accessors[{accessor_index}] is not aligned to {comp_size} bytes")
        span_bytes = stride * (count - 1) + elem_bytes
        if acc_offset + span_bytes > view_length:
            raise ContainerError(f"accessors[{accessor_index}] runs past bufferViews[{view_index}]")
        blob = buffers[buf_index]
        start = view_offset + acc_offset
        if start + span_bytes > len(blob):
            raise ContainerError(f"accessors[{accessor_index}] runs past buffers[{buf_index}]")
        if stride == elem_bytes:
            raw = bytes(blob[start : start + span_bytes])
        else:
            packed = bytearray(needed_bytes)
            for idx in range(count):
                src = start + idx * stride
                dst = idx * elem_bytes
                packed[dst : dst + elem_bytes] = blob[src : src + elem_bytes]
            raw = bytes(packed)
        values = array(code)
        values.frombytes(raw)
        if sys.byteorder == "big":
            values.byteswap()
    else:
        acc_offset = acc.get("byteOffset", 0)
        if type(acc_offset) is not int or acc_offset != 0:
            raise ContainerError(f"accessors[{accessor_index}] has a byteOffset without a bufferView")
        values = array(code)
        values.frombytes(bytes(needed_bytes))

    if has_sparse:
        _apply_sparse(
            acc["sparse"],
            views,
            buffers,
            values,
            count,
            width,
            code,
            comp_size,
            accessor_index,
            has_base=has_buffer_view,
        )

    return values


def _apply_sparse(
    sparse: Any,
    views: list[Any],
    buffers: list[memoryview],
    values: array,
    total_count: int,
    width: int,
    value_code: str,
    value_comp_size: int,
    accessor_index: int,
    *,
    has_base: bool = False,
) -> None:
    """Apply glTF 2.0 sparse accessor overrides in place."""
    if not isinstance(sparse, dict):
        raise ContainerError(f"accessors[{accessor_index}].sparse is not an object")
    sparse_count = sparse.get("count")
    if not _vp.is_count(sparse_count) or sparse_count == 0 or sparse_count > total_count:
        raise ContainerError(f"accessors[{accessor_index}].sparse.count is invalid")

    indices_obj = sparse.get("indices")
    values_obj = sparse.get("values")
    if not isinstance(indices_obj, dict) or not isinstance(values_obj, dict):
        raise ContainerError(f"accessors[{accessor_index}].sparse requires indices and values objects")

    idx_comp = indices_obj.get("componentType")
    if type(idx_comp) is not int or idx_comp not in INDEX_COMPONENTS:
        raise ContainerError(f"accessors[{accessor_index}].sparse.indices.componentType is invalid")
    idx_code, idx_size = INDEX_COMPONENTS[idx_comp]

    def _slice_view(obj: dict[str, Any], elem_bytes: int, align: int, label: str) -> bytes:
        view_idx = obj.get("bufferView")
        if type(view_idx) is not int or not (0 <= view_idx < len(views)) or not isinstance(views[view_idx], dict):
            raise ContainerError(f"accessors[{accessor_index}].sparse.{label}.bufferView is invalid")
        view = views[view_idx]
        buf_idx = view.get("buffer")
        if type(buf_idx) is not int or not (0 <= buf_idx < len(buffers)):
            raise ContainerError(f"accessors[{accessor_index}].sparse.{label} buffer is out of range")
        v_off = view.get("byteOffset", 0)
        v_len = view.get("byteLength")
        s_off = obj.get("byteOffset", 0)
        if not all(_vp.is_count(v) for v in (v_off, v_len, s_off)):
            raise ContainerError(f"accessors[{accessor_index}].sparse.{label} offset/length invalid")
        if (v_off + s_off) % align != 0:
            raise ContainerError(f"accessors[{accessor_index}].sparse.{label} is misaligned")
        need = sparse_count * elem_bytes
        if s_off + need > v_len or v_off + s_off + need > len(buffers[buf_idx]):
            raise ContainerError(f"accessors[{accessor_index}].sparse.{label} runs out of bounds")
        return bytes(buffers[buf_idx][v_off + s_off : v_off + s_off + need])

    idx_raw = _slice_view(indices_obj, idx_size, idx_size, "indices")
    idx_arr = array(idx_code)
    idx_arr.frombytes(idx_raw)
    val_raw = _slice_view(values_obj, width * value_comp_size, value_comp_size, "values")
    val_arr = array(value_code)
    val_arr.frombytes(val_raw)
    if sys.byteorder == "big":
        idx_arr.byteswap()
        val_arr.byteswap()

    previous_idx = -1
    for k, target_idx in enumerate(idx_arr):
        if target_idx >= total_count:
            raise ContainerError(f"accessors[{accessor_index}].sparse index {target_idx} out of range")
        if target_idx <= previous_idx:
            raise ContainerError(
                f"accessors[{accessor_index}].sparse indices must be strictly increasing "
                f"(got {target_idx} after {previous_idx})"
            )
        previous_idx = target_idx
        base_dst = target_idx * width
        if has_base and value_code == "f":
            for w in range(width):
                if not math.isfinite(values[base_dst + w]):
                    raise ContainerError(
                        f"accessors[{accessor_index}].sparse overwrites non-finite base float at index {target_idx}"
                    )
        base_src = k * width
        for w in range(width):
            values[base_dst + w] = val_arr[base_src + w]


def _collect_mesh_instances(document: dict[str, Any]) -> list[tuple[int | None, str, int, tuple[float, ...]]]:
    """Return list of (node_index, label_name, mesh_index, world_matrix)."""
    nodes_raw = document.get("nodes", [])
    meshes_raw = document.get("meshes", [])
    scenes_raw = document.get("scenes", [])
    if not isinstance(nodes_raw, list):
        raise ContainerError("nodes is not an array")
    if not isinstance(meshes_raw, list):
        raise ContainerError("meshes is not an array")
    if not isinstance(scenes_raw, list):
        raise ContainerError("scenes is not an array")

    parents: dict[int, int] = {}
    for i, node in enumerate(nodes_raw):
        if not isinstance(node, dict):
            raise ContainerError(f"nodes[{i}] is not an object")
        children = node.get("children", [])
        if not isinstance(children, list):
            raise ContainerError(f"nodes[{i}].children is not an array")
        for child in children:
            if type(child) is not int or not (0 <= child < len(nodes_raw)):
                raise ContainerError(f"nodes[{i}].children contains invalid index {child!r}")
            if child in parents:
                raise ContainerError(f"nodes[{child}] has multiple parents (DAG fan-out is invalid in glTF 2.0)")
            parents[child] = i

    # Detect cycles across the full node forest before scene traversal.
    settled: set[int] = set()
    for start_node in range(len(nodes_raw)):
        chain: set[int] = set()
        at: int | None = start_node
        while at is not None and at not in settled:
            if at in chain:
                raise ContainerError(f"Node cycle detected at nodes[{at}]")
            chain.add(at)
            at = parents.get(at)
        settled |= chain

    # Determine root nodes to traverse.
    roots: list[int] = []
    if scenes_raw:
        scene_idx = document.get("scene")
        if scene_idx is not None:
            if type(scene_idx) is not int or not (0 <= scene_idx < len(scenes_raw)):
                raise ContainerError(f"scene index {scene_idx!r} is out of range")
            target_scenes = [scenes_raw[scene_idx]]
        else:
            target_scenes = scenes_raw
        for s_idx, scene in enumerate(target_scenes):
            if not isinstance(scene, dict):
                raise ContainerError(f"scenes[{s_idx}] is not an object")
            scene_nodes = scene.get("nodes", [])
            if not isinstance(scene_nodes, list):
                raise ContainerError(f"scenes[{s_idx}].nodes is not an array")
            seen_in_scene: set[int] = set()
            for n in scene_nodes:
                if type(n) is not int or not (0 <= n < len(nodes_raw)):
                    raise ContainerError(f"scenes[{s_idx}].nodes contains invalid index {n!r}")
                if n in seen_in_scene:
                    raise ContainerError(f"scenes[{s_idx}].nodes repeats nodes[{n}]")
                if n in parents:
                    raise ContainerError(f"scenes[{s_idx}].nodes lists non-root nodes[{n}]")
                seen_in_scene.add(n)
                roots.append(n)
    elif nodes_raw:
        roots = [i for i in range(len(nodes_raw)) if i not in parents]

    instances: list[tuple[int | None, str, int, tuple[float, ...]]] = []
    referenced_meshes: set[int] = set()
    visited_count = 0

    for root in roots:
        active: set[int] = set()
        # Stack entries: (node_idx, parent_mat) to enter, or (node_idx, None) to exit active path.
        stack: list[tuple[int, tuple[float, ...] | None]] = [(root, IDENTITY_MATRIX_4X4)]
        while stack:
            node_idx, parent_mat = stack.pop()
            if parent_mat is None:
                active.remove(node_idx)
                continue
            if node_idx in active:
                raise ContainerError(f"Node cycle detected at nodes[{node_idx}]")
            visited_count += 1
            if visited_count > MAX_SCENE_NODE_VISITS:
                raise ContainerError(f"Scene traversal exceeds {MAX_SCENE_NODE_VISITS} node visits")
            active.add(node_idx)
            node = nodes_raw[node_idx]
            local_mat = _node_local_matrix(node, f"nodes[{node_idx}]")
            world_mat = local_mat if parent_mat is IDENTITY_MATRIX_4X4 else (
                parent_mat if local_mat is IDENTITY_MATRIX_4X4 else _matmul4_col(parent_mat, local_mat)
            )
            if "mesh" in node:
                mesh_idx = node["mesh"]
                if type(mesh_idx) is not int or not (0 <= mesh_idx < len(meshes_raw)):
                    raise ContainerError(f"nodes[{node_idx}].mesh is out of range: {mesh_idx!r}")
                mesh_obj = meshes_raw[mesh_idx]
                mesh_name = mesh_obj.get("name", "") if isinstance(mesh_obj, dict) else ""
                label = str(node.get("name") or mesh_name or f"mesh_{mesh_idx}")
                instances.append((node_idx, label, mesh_idx, world_mat))
                referenced_meshes.add(mesh_idx)
            stack.append((node_idx, None))
            children = node.get("children", [])
            for child in reversed(children):
                stack.append((child, world_mat))

    # Include any meshes unreferenced by scene nodes at identity transform.
    for mesh_idx, mesh_obj in enumerate(meshes_raw):
        if mesh_idx not in referenced_meshes:
            mesh_name = mesh_obj.get("name", "") if isinstance(mesh_obj, dict) else ""
            instances.append((None, str(mesh_name or f"mesh_{mesh_idx}"), mesh_idx, IDENTITY_MATRIX_4X4))

    return instances


def _iter_triangles(
    mode: int,
    indices: array | range,
    where: str,
    findings: list[dict[str, str]],
) -> list[tuple[int, int, int]]:
    """Expand glTF primitive indices into (i0, i1, i2) triangle tuples."""
    n = len(indices)
    if mode == PRIMITIVE_MODE_TRIANGLES:
        if n % 3 != 0:
            findings.append(_finding(
                "PRIMITIVE_INCOMPLETE_TRIANGLES",
                "error",
                "silhouette",
                where,
                f"TRIANGLES primitive has {n} indices, which is not a multiple of 3.",
                "Fix index export so every triangle has exactly 3 vertex indices.",
            ))
        tri_end = (n // 3) * 3
        return [(indices[k], indices[k + 1], indices[k + 2]) for k in range(0, tri_end, 3)]
    if mode == PRIMITIVE_MODE_TRIANGLE_STRIP:
        if n < 3:
            return []
        out = []
        for k in range(n - 2):
            if k % 2 == 0:
                out.append((indices[k], indices[k + 1], indices[k + 2]))
            else:
                out.append((indices[k + 1], indices[k], indices[k + 2]))
        return out
    if mode == PRIMITIVE_MODE_TRIANGLE_FAN:
        if n < 3:
            return []
        i0 = indices[0]
        return [(i0, indices[k], indices[k + 1]) for k in range(1, n - 1)]
    return []


def _check_materials(
    document: dict[str, Any],
    findings: list[dict[str, str]],
) -> int:
    """Validate PBR metallic/roughness factors and detect flat untextured plastic."""
    materials = document.get("materials", [])
    if not isinstance(materials, list):
        raise ContainerError("materials is not an array")
    textures = document.get("textures", [])
    if not isinstance(textures, list):
        raise ContainerError("textures is not an array")

    for i, mat in enumerate(materials):
        where = f"materials[{i}]"
        if not isinstance(mat, dict):
            raise ContainerError(f"{where} is not an object")
        mat_name = mat.get("name")
        label = f"{where} ({mat_name})" if isinstance(mat_name, str) and mat_name else where

        if "emissiveFactor" in mat:
            emissive = mat["emissiveFactor"]
            if not (
                isinstance(emissive, list)
                and len(emissive) == 3
                and all(_vp.is_number(v) and 0.0 <= v <= 1.0 for v in emissive)
            ):
                findings.append(_finding(
                    "MATERIAL_FACTOR_OUT_OF_RANGE",
                    "error",
                    "material",
                    label,
                    f"{label}.emissiveFactor is {emissive!r}; expected 3 finite numbers in [0.0, 1.0].",
                    "Set emissiveFactor to 3 RGB values in [0.0, 1.0] in the exported glTF material.",
                ))

        pbr = mat.get("pbrMetallicRoughness")
        if pbr is None:
            pbr = {}
        elif not isinstance(pbr, dict):
            findings.append(_finding(
                "MATERIAL_INVALID_PBR",
                "error",
                "material",
                label,
                f"{label}.pbrMetallicRoughness is not an object.",
                "Provide a valid glTF 2.0 pbrMetallicRoughness object.",
            ))
            continue

        if "baseColorFactor" in pbr:
            base_color = pbr["baseColorFactor"]
            if not (
                isinstance(base_color, list)
                and len(base_color) == 4
                and all(_vp.is_number(v) and 0.0 <= v <= 1.0 for v in base_color)
            ):
                findings.append(_finding(
                    "MATERIAL_FACTOR_OUT_OF_RANGE",
                    "error",
                    "material",
                    label,
                    f"{label}.baseColorFactor is {base_color!r}; expected 4 finite numbers in [0.0, 1.0].",
                    "Set baseColorFactor to 4 RGBA values in [0.0, 1.0] in the exported glTF material.",
                ))

        roughness = pbr.get("roughnessFactor", 1.0)
        metallic = pbr.get("metallicFactor", 1.0)
        valid_factors = True
        for key, val in (("roughnessFactor", roughness), ("metallicFactor", metallic)):
            if not _vp.is_number(val) or not (0.0 <= val <= 1.0):
                valid_factors = False
                findings.append(_finding(
                    "MATERIAL_FACTOR_OUT_OF_RANGE",
                    "error",
                    "material",
                    label,
                    f"{label}.{key} is {val!r}; expected finite number in [0.0, 1.0].",
                    f"Clamp {key} to [0.0, 1.0] in the exported glTF material.",
                ))

        mr_tex = pbr.get("metallicRoughnessTexture")
        has_orm = mr_tex is not None
        if mr_tex is not None:
            tex_idx = mr_tex.get("index") if isinstance(mr_tex, dict) else None
            if type(tex_idx) is not int or not (0 <= tex_idx < len(textures)):
                findings.append(_finding(
                    "MATERIAL_TEXTURE_INVALID",
                    "error",
                    "material",
                    label,
                    f"{label}.metallicRoughnessTexture.index is {tex_idx!r}, outside 0..{len(textures) - 1}.",
                    "Fix the metallicRoughnessTexture index or remove the dangling texture reference.",
                ))

        if (
            valid_factors
            and not has_orm
            and abs(float(roughness) - FLAT_PLASTIC_ROUGHNESS) <= FLAT_PLASTIC_TOLERANCE
            and abs(float(metallic) - FLAT_PLASTIC_METALLIC) <= FLAT_PLASTIC_TOLERANCE
        ):
            findings.append(_finding(
                "MATERIAL_FLAT_PLASTIC",
                "warning",
                "material",
                label,
                (
                    f"{label} uses untextured flat plastic defaults "
                    f"(roughness={float(roughness):.3f}, metallic={float(metallic):.3f}, no ORM map)."
                ),
                (
                    "Attach a metallicRoughnessTexture (ORM map) or calibrate roughnessFactor/metallicFactor "
                    "for the target material (for example, >= 0.75 roughness for matte clay/plaster/stone)."
                ),
            ))

    return len(materials)


def _check_lod_chain(
    group_name: str,
    tiers: list[tuple[int, int, str]],
    thresholds: LintThresholds,
    findings: list[dict[str, str]],
) -> dict[str, Any]:
    """Validate triangle reduction ratios across sorted (tier_index, triangles, label) entries."""
    ordered = sorted(tiers, key=lambda item: item[0])
    transitions: list[dict[str, Any]] = []
    for (prev_tier, prev_tris, prev_label), (next_tier, next_tris, next_label) in zip(ordered, ordered[1:]):
        retention = (next_tris / prev_tris) if prev_tris > 0 else None
        reduction = (1.0 - retention) if retention is not None else None
        transitions.append({
            "from_tier": prev_tier,
            "to_tier": next_tier,
            "from_triangles": prev_tris,
            "to_triangles": next_tris,
            "retention_ratio": round(retention, 4) if retention is not None else None,
            "reduction_ratio": round(reduction, 4) if reduction is not None else None,
        })
        where = f"lod:{group_name} (LOD{prev_tier}->{next_tier})"
        if prev_tris == 0:
            findings.append(_finding(
                "LOD_EMPTY_BASE",
                "error",
                "lod",
                where,
                f"LOD{prev_tier} ({prev_label}) has 0 triangles; cannot compute reduction to LOD{next_tier}.",
                "Export non-empty geometry for the base LOD tier.",
            ))
            continue
        if next_tris >= prev_tris:
            findings.append(_finding(
                "LOD_NOT_REDUCED",
                "error",
                "lod",
                where,
                f"LOD{next_tier} ({next_tris} tris) does not reduce LOD{prev_tier} ({prev_tris} tris).",
                f"Decimate LOD{next_tier} ({next_label}) below {int(prev_tris * thresholds.lod_max_retention_ratio)} triangles.",
            ))
        elif retention is not None and retention > thresholds.lod_max_retention_ratio:
            findings.append(_finding(
                "LOD_REDUCTION_TOO_SMALL",
                "warning",
                "lod",
                where,
                (
                    f"LOD{prev_tier}->LOD{next_tier} retains {retention * 100.0:.1f}% of triangles "
                    f"({prev_tris} -> {next_tris}); limit is <= {thresholds.lod_max_retention_ratio * 100.0:.0f}%."
                ),
                f"Decimate LOD{next_tier} further to achieve at least {(1.0 - thresholds.lod_max_retention_ratio) * 100.0:.0f}% reduction.",
            ))
        elif retention is not None and retention < thresholds.lod_min_retention_ratio:
            findings.append(_finding(
                "LOD_REDUCTION_TOO_AGGRESSIVE",
                "warning",
                "lod",
                where,
                (
                    f"LOD{prev_tier}->LOD{next_tier} retains only {retention * 100.0:.1f}% of triangles "
                    f"({prev_tris} -> {next_tris}); minimum is >= {thresholds.lod_min_retention_ratio * 100.0:.0f}%."
                ),
                f"Add an intermediate LOD tier or relax decimation on LOD{next_tier} to preserve silhouette.",
            ))

    return {
        "group": group_name,
        "tiers": [{"tier": t, "triangles": tris, "label": lbl} for t, tris, lbl in ordered],
        "transitions": transitions,
    }


def _load_document(path: Path, max_bytes: int) -> tuple[int, dict[str, Any], list[memoryview]]:
    """Read and parse a .glb, .gltf, or .vrm file read-only."""
    suffix = path.suffix.lower()
    if suffix not in SUPPORTED_SUFFIXES:
        raise ContainerError(f"Unsupported file suffix {suffix!r}; expected .glb, .gltf, or .vrm")
    try:
        with path.open("rb") as handle:
            data = handle.read(max_bytes + 1)
    except OSError as exc:
        raise ContainerError(f"Cannot read {path}: {exc}") from exc

    if len(data) > max_bytes:
        raise ContainerError(f"File exceeds {max_bytes} bytes")
    if len(data) == 0:
        raise ContainerError("File is empty")

    try:
        if suffix == ".gltf":
            document, binary = _vp.parse_json(data), None
        else:
            document, binary = _vp.split_glb(data)
    except _vp.Broken as exc:
        raise ContainerError(str(exc)) from exc

    asset = document.get("asset")
    version = asset.get("version") if isinstance(asset, dict) else None
    if not isinstance(version, str) or version.split(".")[0] != "2":
        raise ContainerError(f"asset.version is {version!r}, expected glTF 2.x")

    buffers = _load_gltf_buffers(document, binary, path, suffix != ".gltf", max_bytes)
    return len(data), document, buffers


def lint_file(
    path: Path,
    thresholds: LintThresholds | None = None,
    max_bytes: int = MAX_FILE_BYTES,
    external_lod_paths: list[Path] | None = None,
) -> dict[str, Any]:
    """Run all architectural/prop detail lint checks on one glTF/GLB/VRM asset."""
    cfg = thresholds or LintThresholds()
    findings: list[dict[str, str]] = []
    report: dict[str, Any] = {
        "path": str(path),
        "status": "error",
        "bytes": None,
        "metrics": {},
        "findings": findings,
        "summary": {"errors": 0, "warnings": 0},
    }

    try:
        file_bytes, document, buffers = _load_document(path, max_bytes)
        report["bytes"] = file_bytes
        meshes_raw = document.get("meshes", [])
        if not isinstance(meshes_raw, list):
            raise ContainerError("meshes is not an array")
        if not meshes_raw:
            raise ContainerError("Asset contains no meshes")

        instances = _collect_mesh_instances(document)
        material_count = _check_materials(document, findings)

        total_primitives = 0
        total_vertices = 0
        total_triangles = 0
        total_degenerate = 0
        total_non_unit_normals = 0
        total_area_m2 = 0.0

        min_x = math.inf
        min_y = math.inf
        min_z = math.inf
        max_x = -math.inf
        max_y = -math.inf
        max_z = -math.inf

        checked_normal_accessors: set[int] = set()
        accessor_cache: dict[tuple[int, str], array] = {}
        expanded_state: list[int] = [0]
        lod_groups: dict[str, dict[int, tuple[int, str]]] = {}

        def _read_cached_accessor(
            accessor_index: Any,
            allowed_components: dict[int, tuple[str, int]],
            expected_type: str,
            where: str,
        ) -> array:
            if type(accessor_index) is int:
                cache_key = (accessor_index, expected_type)
                cached = accessor_cache.get(cache_key)
                if cached is not None:
                    acc_obj = document.get("accessors", [])[accessor_index]
                    if isinstance(acc_obj, dict) and acc_obj.get("componentType") in allowed_components:
                        return cached
            decoded = _read_accessor(
                document,
                buffers,
                accessor_index,
                allowed_components,
                expected_type,
                where,
                max_bytes=max_bytes,
                expanded_state=expanded_state,
            )
            if type(accessor_index) is int:
                accessor_cache[(accessor_index, expected_type)] = decoded
            return decoded

        deg_area_2_sq_limit = (2.0 * DEGENERATE_TRIANGLE_AREA_EPSILON_M2) ** 2

        for node_idx, label, mesh_idx, world_mat in instances:
            mesh_obj = meshes_raw[mesh_idx]
            if not isinstance(mesh_obj, dict):
                raise ContainerError(f"meshes[{mesh_idx}] is not an object")
            primitives = mesh_obj.get("primitives")
            if not isinstance(primitives, list) or not primitives:
                findings.append(_finding(
                    "MESH_NO_PRIMITIVES",
                    "error",
                    "silhouette",
                    f"meshes[{mesh_idx}] ({label})",
                    f"meshes[{mesh_idx}] has no primitives.",
                    "Remove empty meshes or export valid triangle primitives.",
                ))
                continue

            is_identity = world_mat is IDENTITY_MATRIX_4X4
            m0, m1, m2 = world_mat[0], world_mat[1], world_mat[2]
            m4, m5, m6 = world_mat[4], world_mat[5], world_mat[6]
            m8, m9, m10 = world_mat[8], world_mat[9], world_mat[10]
            m12, m13, m14 = world_mat[12], world_mat[13], world_mat[14]

            instance_tris = 0

            for prim_idx, prim in enumerate(primitives):
                where = f"meshes[{mesh_idx}].primitives[{prim_idx}]"
                if not isinstance(prim, dict):
                    raise ContainerError(f"{where} is not an object")
                attrs = prim.get("attributes")
                if not isinstance(attrs, dict) or "POSITION" not in attrs:
                    raise ContainerError(f"{where} is missing POSITION attribute")

                total_primitives += 1
                if "material" not in prim:
                    findings.append(_finding(
                        "MATERIAL_MISSING",
                        "warning",
                        "material",
                        where,
                        f"{where} has no material assigned.",
                        "Assign a calibrated PBR material so surface response is explicit.",
                    ))
                else:
                    mat_idx = prim["material"]
                    if type(mat_idx) is not int or not (0 <= mat_idx < material_count):
                        findings.append(_finding(
                            "MATERIAL_INDEX_OUT_OF_RANGE",
                            "error",
                            "material",
                            where,
                            f"{where}.material is {mat_idx!r}, outside 0..{material_count - 1}.",
                            "Fix the primitive material index so it points to an existing material.",
                        ))

                pos_raw = _read_cached_accessor(
                    attrs["POSITION"],
                    {FLOAT_COMPONENT_TYPE: ("f", 4)}, "VEC3", f"{where}.POSITION",
                )
                vert_count = len(pos_raw) // 3
                total_vertices += vert_count

                # Transform positions to world space and validate finiteness.
                world_pos: list[float] = [0.0] * (vert_count * 3)
                non_finite_pos = 0
                if is_identity:
                    for v_i in range(0, vert_count * 3, 3):
                        px, py, pz = pos_raw[v_i], pos_raw[v_i + 1], pos_raw[v_i + 2]
                        world_pos[v_i] = px
                        world_pos[v_i + 1] = py
                        world_pos[v_i + 2] = pz
                        if not (math.isfinite(px) and math.isfinite(py) and math.isfinite(pz)):
                            non_finite_pos += 1
                else:
                    for v_i in range(0, vert_count * 3, 3):
                        x, y, z = pos_raw[v_i], pos_raw[v_i + 1], pos_raw[v_i + 2]
                        if not (math.isfinite(x) and math.isfinite(y) and math.isfinite(z)):
                            world_pos[v_i] = math.nan
                            world_pos[v_i + 1] = math.nan
                            world_pos[v_i + 2] = math.nan
                            non_finite_pos += 1
                            continue
                        px = m0 * x + m4 * y + m8 * z + m12
                        py = m1 * x + m5 * y + m9 * z + m13
                        pz = m2 * x + m6 * y + m10 * z + m14
                        world_pos[v_i] = px
                        world_pos[v_i + 1] = py
                        world_pos[v_i + 2] = pz
                        if not (math.isfinite(px) and math.isfinite(py) and math.isfinite(pz)):
                            non_finite_pos += 1

                if non_finite_pos:
                    findings.append(_finding(
                        "NON_FINITE_POSITION",
                        "error",
                        "silhouette",
                        where,
                        f"{where} has {non_finite_pos} vertices with NaN or infinite coordinates.",
                        "Clean invalid vertices before exporting to glTF/GLB.",
                    ))

                # Check authored NORMAL vectors for finiteness and unit length.
                if "NORMAL" in attrs:
                    norm_acc_idx = attrs["NORMAL"]
                    norm_raw = _read_cached_accessor(
                        norm_acc_idx,
                        {FLOAT_COMPONENT_TYPE: ("f", 4)}, "VEC3", f"{where}.NORMAL",
                    )
                    if len(norm_raw) // 3 != vert_count:
                        findings.append(_finding(
                            "ATTRIBUTE_COUNT_MISMATCH",
                            "error",
                            "silhouette",
                            where,
                            f"{where}.NORMAL has {len(norm_raw) // 3} entries vs {vert_count} POSITION vertices.",
                            "Ensure NORMAL and POSITION accessors have identical vertex counts.",
                        ))
                    if norm_acc_idx not in checked_normal_accessors:
                        checked_normal_accessors.add(norm_acc_idx)
                        non_finite_normals = 0
                        non_unit_count = 0
                        for n_i in range(0, len(norm_raw), 3):
                            nx, ny, nz = norm_raw[n_i], norm_raw[n_i + 1], norm_raw[n_i + 2]
                            if not (math.isfinite(nx) and math.isfinite(ny) and math.isfinite(nz)):
                                non_finite_normals += 1
                            elif abs(math.hypot(nx, ny, nz) - 1.0) > NORMAL_UNIT_TOLERANCE:
                                non_unit_count += 1
                        if non_finite_normals:
                            findings.append(_finding(
                                "NON_FINITE_NORMAL",
                                "error",
                                "silhouette",
                                where,
                                f"{where}.NORMAL contains {non_finite_normals} NaN or infinite vectors.",
                                "Recompute vertex normals before export.",
                            ))
                        if non_unit_count:
                            total_non_unit_normals += non_unit_count
                            findings.append(_finding(
                                "NON_UNIT_NORMALS",
                                "warning",
                                "silhouette",
                                where,
                                (
                                    f"{where}.NORMAL has {non_unit_count} non-unit normal vectors "
                                    f"(tolerance +/-{NORMAL_UNIT_TOLERANCE})."
                                ),
                                "Normalize all vertex normals and remove zero-length normals on export.",
                            ))

                # Expand triangles and compute surface area + degenerate count.
                mode = prim.get("mode", PRIMITIVE_MODE_TRIANGLES)
                if type(mode) is not int:
                    raise ContainerError(f"{where}.mode must be an integer, got {mode!r}")

                if "indices" in prim:
                    indices: array | range = _read_cached_accessor(
                        prim["indices"],
                        INDEX_COMPONENTS, "SCALAR", f"{where}.indices",
                    )
                else:
                    indices = range(vert_count)

                triangles = _iter_triangles(mode, indices, where, findings)
                out_of_range = 0
                prim_degenerate = 0
                prim_area_m2 = 0.0
                has_indices = "indices" in prim
                referenced_verts: set[int] = set()

                for i0, i1, i2 in triangles:
                    if i0 >= vert_count or i1 >= vert_count or i2 >= vert_count:
                        out_of_range += 1
                        continue
                    if has_indices:
                        referenced_verts.add(i0)
                        referenced_verts.add(i1)
                        referenced_verts.add(i2)
                    if i0 == i1 or i1 == i2 or i0 == i2:
                        prim_degenerate += 1
                        continue
                    p0 = i0 * 3
                    p1 = i1 * 3
                    p2 = i2 * 3
                    ax, ay, az = world_pos[p0], world_pos[p0 + 1], world_pos[p0 + 2]
                    e1x = world_pos[p1] - ax
                    e1y = world_pos[p1 + 1] - ay
                    e1z = world_pos[p1 + 2] - az
                    e2x = world_pos[p2] - ax
                    e2y = world_pos[p2 + 1] - ay
                    e2z = world_pos[p2 + 2] - az
                    cx = e1y * e2z - e1z * e2y
                    cy = e1z * e2x - e1x * e2z
                    cz = e1x * e2y - e1y * e2x
                    cross_sq = cx * cx + cy * cy + cz * cz
                    if not math.isfinite(cross_sq):
                        continue
                    if cross_sq <= deg_area_2_sq_limit:
                        prim_degenerate += 1
                    else:
                        prim_area_m2 += 0.5 * math.sqrt(cross_sq)

                # Measure bounds strictly over referenced vertices for indexed primitives
                # (or all vertices for non-indexed primitives).
                if has_indices:
                    if mode not in (
                        PRIMITIVE_MODE_TRIANGLES,
                        PRIMITIVE_MODE_TRIANGLE_STRIP,
                        PRIMITIVE_MODE_TRIANGLE_FAN,
                    ):
                        bound_indices: set[int] | range = {idx for idx in indices if idx < vert_count}
                    else:
                        bound_indices = referenced_verts
                else:
                    bound_indices = range(vert_count)

                for v_idx in bound_indices:
                    base = v_idx * 3
                    px, py, pz = world_pos[base], world_pos[base + 1], world_pos[base + 2]
                    if not (math.isfinite(px) and math.isfinite(py) and math.isfinite(pz)):
                        continue
                    if px < min_x:
                        min_x = px
                    if px > max_x:
                        max_x = px
                    if py < min_y:
                        min_y = py
                    if py > max_y:
                        max_y = py
                    if pz < min_z:
                        min_z = pz
                    if pz > max_z:
                        max_z = pz

                if out_of_range:
                    findings.append(_finding(
                        "PRIMITIVE_INDEX_OUT_OF_RANGE",
                        "error",
                        "silhouette",
                        where,
                        f"{where} has {out_of_range} triangles referencing vertex indices >= {vert_count}.",
                        "Rebuild index buffers so all indices fall within 0..vertex_count-1.",
                    ))
                if prim_degenerate:
                    total_degenerate += prim_degenerate
                    findings.append(_finding(
                        "DEGENERATE_TRIANGLES",
                        "error",
                        "silhouette",
                        where,
                        (
                            f"{where} contains {prim_degenerate} degenerate zero-area triangles "
                            f"(out of {len(triangles)})."
                        ),
                        "Merge duplicate vertices by distance and delete zero-area/collinear faces before export.",
                    ))

                total_triangles += len(triangles)
                instance_tris += len(triangles)
                total_area_m2 += prim_area_m2

            # Collect in-file LOD tiers by node/mesh naming convention (e.g. Pillar_LOD0, Pillar_LOD1).
            lod_match = LOD_NAME_RE.match(label)
            if lod_match:
                group = (lod_match.group("base") or "default").lower()
                tier = int(lod_match.group("tier"))
                prev_tris, prev_lbl = lod_groups.setdefault(group, {}).get(tier, (0, label))
                lod_groups[group][tier] = (prev_tris + instance_tris, prev_lbl)

        # Evaluate aggregate grounding and silhouette metrics.
        has_bounds = math.isfinite(min_x) and math.isfinite(max_x)
        if not has_bounds:
            findings.append(_finding(
                "MESH_NO_FINITE_GEOMETRY",
                "error",
                "silhouette",
                "scene",
                "Asset has no finite vertex positions to measure bounds or grounding.",
                "Export at least one non-empty mesh with finite POSITION coordinates.",
            ))
            bounds_min = None
            bounds_max = None
            extents = None
            min_y_mm = None
            aspect_ratios: dict[str, float | None] = {
                "max_to_min": None,
                "footprint": None,
                "height_to_footprint": None,
            }
        else:
            dx = max_x - min_x
            dy = max_y - min_y
            dz = max_z - min_z
            bounds_min = [round(min_x, 6), round(min_y, 6), round(min_z, 6)]
            bounds_max = [round(max_x, 6), round(max_y, 6), round(max_z, 6)]
            extents = [round(dx, 6), round(dy, 6), round(dz, 6)]
            min_y_mm = round(min_y * MM_PER_M, 3)

            # 1. Base grounding check.
            max_float_m = cfg.max_float_mm / MM_PER_M
            max_sink_m = cfg.max_sink_mm / MM_PER_M
            if min_y > max_float_m + FLOAT32_GROUND_EPSILON_M:
                findings.append(_finding(
                    "GROUNDING_FLOATING",
                    "error",
                    "grounding",
                    "scene",
                    (
                        f"Prop floats above ground plane: min.y = {min_y * MM_PER_M:.2f} mm "
                        f"(limit <= {cfg.max_float_mm:.1f} mm)."
                    ),
                    f"Lower asset origin/geometry by {min_y * MM_PER_M:.2f} mm so its base rests on y = 0.0 m.",
                ))
            elif min_y < -max_sink_m - FLOAT32_GROUND_EPSILON_M:
                findings.append(_finding(
                    "GROUNDING_SUNK",
                    "error",
                    "grounding",
                    "scene",
                    (
                        f"Prop is sunk deeply below ground plane: min.y = {min_y * MM_PER_M:.2f} mm "
                        f"(limit >= -{cfg.max_sink_mm:.1f} mm)."
                    ),
                    f"Raise asset geometry by {-min_y * MM_PER_M:.2f} mm so its base sits within -{cfg.max_sink_mm:.0f}..+{cfg.max_float_mm:.0f} mm of y = 0.0 m.",
                ))

            # 2. Bounding-box aspect ratios.
            max_ext = max(dx, dy, dz)
            min_ext = min(dx, dy, dz)
            foot_max = max(dx, dz)
            foot_min = min(dx, dz)
            if max_ext <= MIN_BOUNDING_EXTENT_M:
                findings.append(_finding(
                    "BOUNDING_BOX_DEGENERATE",
                    "error",
                    "silhouette",
                    "scene",
                    f"Bounding box has near-zero extent ({dx:.6f} x {dy:.6f} x {dz:.6f} m).",
                    "Verify export scale (1.0 unit = 1 metre) and non-collapsed geometry.",
                ))
                max_to_min: float | None = None
                footprint_ratio: float | None = None
                height_to_footprint: float | None = None
            else:
                max_to_min = (max_ext / min_ext) if min_ext > 0.0 else math.inf
                footprint_ratio = (foot_max / foot_min) if foot_min > 0.0 else (math.inf if foot_max > 0.0 else None)
                height_to_footprint = (dy / foot_max) if foot_max > 0.0 else math.inf
                if max_to_min > cfg.max_aspect_ratio:
                    ratio_text = "inf (flat axis)" if math.isinf(max_to_min) else f"{max_to_min:.1f}:1"
                    findings.append(_finding(
                        "ASPECT_RATIO_EXTREME",
                        "warning",
                        "silhouette",
                        "scene",
                        (
                            f"Bounding-box aspect ratio {ratio_text} exceeds {cfg.max_aspect_ratio:.1f}:1 "
                            f"(extents {dx:.3f} x {dy:.3f} x {dz:.3f} m)."
                        ),
                        "Add real structural thickness/depth instead of paper-thin cards or needle geometry.",
                    ))

            aspect_ratios = {
                "max_to_min": (None if max_to_min is None or math.isinf(max_to_min) else round(max_to_min, 3)),
                "footprint": (None if footprint_ratio is None or math.isinf(footprint_ratio) else round(footprint_ratio, 3)),
                "height_to_footprint": (
                    None if height_to_footprint is None or math.isinf(height_to_footprint)
                    else round(height_to_footprint, 3)
                ),
            }

        # 3. Triangle density per square metre.
        valid_triangles = total_triangles - total_degenerate
        tris_per_m2: float | None = None
        if total_triangles == 0:
            findings.append(_finding(
                "MESH_NO_TRIANGLES",
                "error",
                "silhouette",
                "scene",
                "Asset contains 0 triangles.",
                "Export triangulated mesh geometry.",
            ))
        elif total_area_m2 > 0.0:
            tris_per_m2 = valid_triangles / total_area_m2
            if tris_per_m2 < cfg.min_tris_per_m2:
                findings.append(_finding(
                    "TRIANGLE_DENSITY_LOW",
                    "warning",
                    "silhouette",
                    "scene",
                    (
                        f"Triangle density {tris_per_m2:.2f} tris/m^2 is below {cfg.min_tris_per_m2:.2f} tris/m^2 "
                        f"({valid_triangles} valid tris across {total_area_m2:.3f} m^2)."
                    ),
                    "Add silhouette bevels, chamfers, trims, or structural reliefs rather than bare blockout faces.",
                ))
            elif tris_per_m2 > cfg.max_tris_per_m2:
                findings.append(_finding(
                    "TRIANGLE_DENSITY_HIGH",
                    "warning",
                    "silhouette",
                    "scene",
                    (
                        f"Triangle density {tris_per_m2:.1f} tris/m^2 exceeds {cfg.max_tris_per_m2:.1f} tris/m^2 "
                        f"({valid_triangles} valid tris across {total_area_m2:.3f} m^2)."
                    ),
                    "Decimate high-poly sculpt density and bake micro-detail into normal maps.",
                ))

        # 4. Optional in-file and external LOD chain checks.
        lod_reports: list[dict[str, Any]] = []
        for group, tier_map in sorted(lod_groups.items()):
            if len(tier_map) >= 2:
                entries = [(tier, tris, lbl) for tier, (tris, lbl) in tier_map.items()]
                lod_reports.append(_check_lod_chain(group, entries, cfg, findings))

        if external_lod_paths:
            ext_entries: list[tuple[int, int, str]] = [(0, total_triangles, str(path))]
            for tier_idx, lod_path in enumerate(external_lod_paths, start=1):
                sub_report = lint_file(lod_path, thresholds=cfg, max_bytes=max_bytes)
                if sub_report["status"] == "error":
                    findings.append(_finding(
                        "LOD_FILE_INVALID",
                        "error",
                        "lod",
                        f"lod:external (LOD{tier_idx}: {lod_path})",
                        f"External LOD{tier_idx} file {lod_path} failed to load: {sub_report['findings'][0]['message']}",
                        "Fix the malformed external LOD glTF/GLB asset.",
                    ))
                    ext_entries = []
                    break
                if sub_report["status"] == "fail":
                    for sub_finding in sub_report["findings"]:
                        if sub_finding["severity"] == "error":
                            findings.append(_finding(
                                sub_finding["code"],
                                sub_finding["severity"],
                                sub_finding["category"],
                                f"lod:external (LOD{tier_idx}: {lod_path}) {sub_finding['location']}",
                                f"External LOD{tier_idx} ({lod_path}): {sub_finding['message']}",
                                sub_finding["suggestion"],
                            ))
                ext_entries.append((tier_idx, int(sub_report["metrics"].get("triangles", 0)), str(lod_path)))
            if len(ext_entries) >= 2:
                lod_reports.append(_check_lod_chain("external", ext_entries, cfg, findings))

        report["metrics"] = {
            "meshes": len(meshes_raw),
            "primitives": total_primitives,
            "vertices": total_vertices,
            "triangles": total_triangles,
            "degenerate_triangles": total_degenerate,
            "non_unit_normals": total_non_unit_normals,
            "bounds_min_m": bounds_min,
            "bounds_max_m": bounds_max,
            "extents_m": extents,
            "min_y_mm": min_y_mm,
            "aspect_ratios": aspect_ratios,
            "surface_area_m2": round(total_area_m2, 6),
            "triangles_per_m2": round(tris_per_m2, 3) if tris_per_m2 is not None else None,
            "materials": material_count,
            "lod_chains": lod_reports,
        }

        error_count = sum(1 for f in findings if f["severity"] == "error")
        warning_count = sum(1 for f in findings if f["severity"] == "warning")
        report["summary"] = {"errors": error_count, "warnings": warning_count}
        report["status"] = "fail" if error_count else ("warn" if warning_count else "pass")
    except ContainerError as exc:
        findings.append(_finding(
            "CONTAINER_INVALID",
            "error",
            "container",
            str(path),
            str(exc),
            "Re-export a valid glTF 2.0 / GLB file and verify it with tools/validate_props.py.",
        ))
        report["summary"] = {"errors": len(findings), "warnings": 0}
        report["status"] = "error"

    return report


def format_text_report(reports: list[dict[str, Any]]) -> str:
    """Render lint reports in concise human-readable text."""
    lines: list[str] = []
    for rep in reports:
        m = rep.get("metrics") or {}
        header = f"{rep['status'].upper()} {rep['path']}"
        if m:
            min_y_str = f"{m['min_y_mm']:.2f}mm" if m.get("min_y_mm") is not None else "n/a"
            dens_str = f"{m['triangles_per_m2']:.2f}/m2" if m.get("triangles_per_m2") is not None else "n/a"
            header += (
                f" tris={m.get('triangles', 0)}"
                f" deg={m.get('degenerate_triangles', 0)}"
                f" min_y={min_y_str}"
                f" density={dens_str}"
                f" materials={m.get('materials', 0)}"
                f" errors={rep['summary']['errors']}"
                f" warnings={rep['summary']['warnings']}"
            )
        lines.append(header)
        for item in rep["findings"]:
            lines.append(
                f"  [{item['severity'].upper()}] {item['code']} ({item['location']}): {item['message']}"
            )
            lines.append(f"    fix: {item['suggestion']}")
    return "\n".join(lines)


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
        allow_abbrev=False,
    )
    parser.add_argument("paths", nargs="+", type=Path, help=".glb, .gltf, or .vrm files to inspect")
    parser.add_argument(
        "--format",
        choices=("text", "json"),
        default="text",
        help="output format (default: text)",
    )
    parser.add_argument("--json", action="store_true", help="shorthand for --format json")
    parser.add_argument("--json-out", type=Path, help="write JSON report to a new file (never overwritten)")
    parser.add_argument(
        "--lod",
        action="append",
        type=Path,
        default=[],
        metavar="PATH",
        help="optional external lower-detail LOD file(s) in order (LOD1, LOD2, ...) for a single LOD0 input",
    )
    parser.add_argument("--warnings-as-errors", action="store_true", help="exit 1 if any warnings are reported")
    parser.add_argument("--max-bytes", type=int, default=MAX_FILE_BYTES, help="file size cap in bytes")
    parser.add_argument(
        "--max-float-mm",
        type=float,
        default=DEFAULT_GROUND_FLOAT_MAX_MM,
        help="maximum allowed min.y height above ground in mm (default: 5.0)",
    )
    parser.add_argument(
        "--max-sink-mm",
        type=float,
        default=DEFAULT_GROUND_SINK_MAX_MM,
        help="maximum allowed min.y depth below ground in mm (default: 20.0)",
    )
    parser.add_argument(
        "--max-aspect-ratio",
        type=float,
        default=DEFAULT_MAX_ASPECT_RATIO,
        help="maximum bounding-box max/min extent ratio before warning (default: 25.0)",
    )
    parser.add_argument(
        "--min-tris-per-m2",
        type=float,
        default=DEFAULT_MIN_TRIANGLES_PER_M2,
        help="minimum triangle density per square metre before warning (default: 2.0)",
    )
    parser.add_argument(
        "--max-tris-per-m2",
        type=float,
        default=DEFAULT_MAX_TRIANGLES_PER_M2,
        help="maximum triangle density per square metre before warning (default: 50000.0)",
    )
    parser.add_argument(
        "--lod-max-retention",
        type=float,
        default=DEFAULT_LOD_MAX_RETENTION_RATIO,
        help="maximum triangle retention ratio per LOD step (default: 0.60)",
    )
    parser.add_argument(
        "--lod-min-retention",
        type=float,
        default=DEFAULT_LOD_MIN_RETENTION_RATIO,
        help="minimum triangle retention ratio per LOD step (default: 0.05)",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    raw_argv = sys.argv[1:] if argv is None else list(argv)
    parser = _build_parser()
    refused = sorted({arg.partition("=")[0] for arg in raw_argv} & REFUSED_WRITE_FLAGS)
    if refused:
        parser.error(f"{', '.join(refused)} refused. This linter is read-only and never modifies assets.")

    args = parser.parse_args(raw_argv)
    float_opts = (
        args.max_float_mm,
        args.max_sink_mm,
        args.max_aspect_ratio,
        args.min_tris_per_m2,
        args.max_tris_per_m2,
        args.lod_max_retention,
        args.lod_min_retention,
    )
    if not all(math.isfinite(v) for v in float_opts):
        parser.error("all numeric threshold flags must be finite numbers")
    if args.max_bytes < 1:
        parser.error("--max-bytes must be positive")
    if args.max_float_mm < 0.0 or args.max_sink_mm < 0.0:
        parser.error("--max-float-mm and --max-sink-mm must be non-negative")
    if args.max_aspect_ratio < 1.0:
        parser.error("--max-aspect-ratio must be >= 1.0")
    if args.min_tris_per_m2 < 0.0 or args.max_tris_per_m2 <= args.min_tris_per_m2:
        parser.error("triangle density bounds must satisfy 0 <= min < max")
    if not (0.0 < args.lod_min_retention < args.lod_max_retention < 1.0):
        parser.error("LOD retention ratios must satisfy 0 < min < max < 1")
    if args.lod and len(args.paths) != 1:
        parser.error("--lod requires exactly one primary LOD0 asset path")
    if args.json_out and args.json_out.suffix.lower() in SUPPORTED_SUFFIXES:
        parser.error("--json-out must not name a glTF/GLB/VRM asset")

    thresholds = LintThresholds(
        max_float_mm=args.max_float_mm,
        max_sink_mm=args.max_sink_mm,
        max_aspect_ratio=args.max_aspect_ratio,
        min_tris_per_m2=args.min_tris_per_m2,
        max_tris_per_m2=args.max_tris_per_m2,
        lod_max_retention_ratio=args.lod_max_retention,
        lod_min_retention_ratio=args.lod_min_retention,
    )

    reports: list[dict[str, Any]] = []
    for path in args.paths:
        reports.append(
            lint_file(
                path,
                thresholds=thresholds,
                max_bytes=args.max_bytes,
                external_lod_paths=args.lod if args.lod else None,
            )
        )

    payload = {"files": reports}
    output_format = "json" if args.json else args.format
    if output_format == "json":
        _vp.show(json.dumps(payload, indent=2))
    else:
        _vp.show(format_text_report(reports))

    if args.json_out:
        try:
            with args.json_out.open("x", encoding="utf-8", newline="\n") as handle:
                json.dump(payload, handle, indent=2)
                handle.write("\n")
        except OSError as exc:
            _vp.show(str(exc), sys.stderr)
            return 2

    if any(r["status"] == "error" for r in reports):
        return 2
    if any(r["status"] == "fail" for r in reports):
        return 1
    if args.warnings_as_errors and any(r["status"] == "warn" for r in reports):
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
