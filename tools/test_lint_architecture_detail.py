"""Offline unit tests for tools/lint_architecture_detail.py."""

from __future__ import annotations

import base64
from contextlib import redirect_stderr, redirect_stdout
import io
import json
import math
from pathlib import Path
import struct
import sys
from tempfile import TemporaryDirectory
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import lint_architecture_detail as linter
import validate_props as props
sys.path.pop(0)


def _pad4(data: bytes, fill: bytes = b"\x00") -> bytes:
    rem = len(data) % 4
    return data if rem == 0 else data + fill * (4 - rem)


def _pack_glb(document: dict, binary: bytes) -> bytes:
    json_bytes = _pad4(json.dumps(document).encode("utf-8"), b" ")
    bin_bytes = _pad4(binary, b"\x00")
    chunks = struct.pack("<II", len(json_bytes), props.JSON_CHUNK) + json_bytes
    chunks += struct.pack("<II", len(bin_bytes), props.BIN_CHUNK) + bin_bytes
    return struct.pack("<4sII", b"glTF", 2, 12 + len(chunks)) + chunks


def _subdivided_box_geometry(
    size_x: float = 0.8,
    size_y: float = 1.2,
    size_z: float = 0.8,
    y_min: float = 0.0,
    subdiv: int = 2,
) -> tuple[list[tuple[float, float, float]], list[tuple[float, float, float]], list[int]]:
    """Build a closed, outward-facing subdivided box with unit normals."""
    hx = size_x / 2.0
    hz = size_z / 2.0
    y0 = y_min
    y1 = y_min + size_y

    positions: list[tuple[float, float, float]] = []
    normals: list[tuple[float, float, float]] = []
    indices: list[int] = []

    # Six faces defined by origin, u-axis, v-axis, and unit outward normal.
    faces = (
        ((-hx, y0, hz), (size_x, 0.0, 0.0), (0.0, size_y, 0.0), (0.0, 0.0, 1.0)),
        ((hx, y0, -hz), (-size_x, 0.0, 0.0), (0.0, size_y, 0.0), (0.0, 0.0, -1.0)),
        ((hx, y0, hz), (0.0, 0.0, -size_z), (0.0, size_y, 0.0), (1.0, 0.0, 0.0)),
        ((-hx, y0, -hz), (0.0, 0.0, size_z), (0.0, size_y, 0.0), (-1.0, 0.0, 0.0)),
        ((-hx, y1, hz), (size_x, 0.0, 0.0), (0.0, 0.0, -size_z), (0.0, 1.0, 0.0)),
        ((-hx, y0, -hz), (size_x, 0.0, 0.0), (0.0, 0.0, size_z), (0.0, -1.0, 0.0)),
    )

    for origin, u_vec, v_vec, normal in faces:
        base = len(positions)
        for iy in range(subdiv + 1):
            fv = iy / subdiv
            for ix in range(subdiv + 1):
                fu = ix / subdiv
                px = origin[0] + u_vec[0] * fu + v_vec[0] * fv
                py = origin[1] + u_vec[1] * fu + v_vec[1] * fv
                pz = origin[2] + u_vec[2] * fu + v_vec[2] * fv
                positions.append((px, py, pz))
                normals.append(normal)
        stride = subdiv + 1
        for iy in range(subdiv):
            for ix in range(subdiv):
                v00 = base + iy * stride + ix
                v10 = v00 + 1
                v01 = v00 + stride
                v11 = v01 + 1
                indices.extend((v00, v10, v11, v00, v11, v01))

    return positions, normals, indices


def _build_glb_from_meshes(
    meshes_spec: list[dict],
    materials: list[dict] | None = None,
    textures: list[dict] | None = None,
    nodes: list[dict] | None = None,
    scenes: list[dict] | None = None,
) -> tuple[dict, bytes]:
    """Assemble a valid glTF 2.0 document + BIN buffer from mesh specs."""
    blob = bytearray()
    buffer_views: list[dict] = []
    accessors: list[dict] = []
    meshes: list[dict] = []

    def add_view(raw: bytes) -> int:
        while len(blob) % 4:
            blob.append(0)
        offset = len(blob)
        blob.extend(raw)
        buffer_views.append({"buffer": 0, "byteOffset": offset, "byteLength": len(raw)})
        return len(buffer_views) - 1

    for spec in meshes_spec:
        positions = spec["positions"]
        normals = spec.get("normals")
        indices = spec.get("indices")
        mat_idx = spec.get("material", 0)
        mode = spec.get("mode", linter.PRIMITIVE_MODE_TRIANGLES)

        pos_flat = [coord for p in positions for coord in p]
        pos_view = add_view(struct.pack(f"<{len(pos_flat)}f", *pos_flat))
        pos_acc: dict = {
            "bufferView": pos_view,
            "componentType": linter.FLOAT_COMPONENT_TYPE,
            "count": len(positions),
            "type": "VEC3",
        }
        if positions and all(math.isfinite(c) for c in pos_flat):
            pos_acc["min"] = [min(p[a] for p in positions) for a in range(3)]
            pos_acc["max"] = [max(p[a] for p in positions) for a in range(3)]
        accessors.append(pos_acc)
        attrs: dict[str, int] = {"POSITION": len(accessors) - 1}

        if normals is not None:
            norm_flat = [coord for n in normals for coord in n]
            norm_view = add_view(struct.pack(f"<{len(norm_flat)}f", *norm_flat))
            accessors.append({
                "bufferView": norm_view,
                "componentType": linter.FLOAT_COMPONENT_TYPE,
                "count": len(normals),
                "type": "VEC3",
            })
            attrs["NORMAL"] = len(accessors) - 1

        prim: dict = {"attributes": attrs, "mode": mode}
        if mat_idx is not None:
            prim["material"] = mat_idx

        if indices is not None:
            idx_view = add_view(struct.pack(f"<{len(indices)}H", *indices))
            accessors.append({
                "bufferView": idx_view,
                "componentType": 5123,
                "count": len(indices),
                "type": "SCALAR",
            })
            prim["indices"] = len(accessors) - 1

        mesh_entry: dict = {"primitives": [prim]}
        if "name" in spec:
            mesh_entry["name"] = spec["name"]
        meshes.append(mesh_entry)

    if materials is None:
        materials = [{
            "name": "gray_clay_stone",
            "pbrMetallicRoughness": {
                "baseColorFactor": [0.55, 0.55, 0.55, 1.0],
                "roughnessFactor": 0.85,
                "metallicFactor": 0.0,
            },
        }]

    if nodes is None:
        nodes = [{"name": spec.get("node_name", f"prop_{i}"), "mesh": i} for i, spec in enumerate(meshes_spec)]
    if scenes is None:
        scenes = [{"nodes": list(range(len(nodes)))}]

    doc: dict = {
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": scenes,
        "nodes": nodes,
        "meshes": meshes,
        "materials": materials,
        "accessors": accessors,
        "bufferViews": buffer_views,
        "buffers": [{"byteLength": len(blob)}],
    }
    if textures is not None:
        doc["textures"] = textures
    return doc, bytes(blob)


def _valid_prop_glb(
    y_min: float = 0.0,
    size_x: float = 0.8,
    size_y: float = 1.2,
    size_z: float = 0.8,
    subdiv: int = 2,
    materials: list[dict] | None = None,
    textures: list[dict] | None = None,
    nodes: list[dict] | None = None,
) -> bytes:
    positions, normals, indices = _subdivided_box_geometry(size_x, size_y, size_z, y_min, subdiv)
    doc, blob = _build_glb_from_meshes(
        [{"name": "plinth", "positions": positions, "normals": normals, "indices": indices}],
        materials=materials,
        textures=textures,
        nodes=nodes,
    )
    return _pack_glb(doc, blob)


class LintArchitectureDetailTests(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def write(self, name: str, data: bytes) -> Path:
        path = self.root / name
        path.write_bytes(data)
        return path

    def run_cli(self, *args: str) -> tuple[int, str, str]:
        out, err = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            code = linter.main(list(args))
        return code, out.getvalue(), err.getvalue()

    def finding_codes(self, report: dict) -> list[str]:
        return [item["code"] for item in report["findings"]]

    def test_valid_grounded_asset_passes_text_and_json_read_only(self):
        path = self.write("valid_plinth.glb", _valid_prop_glb())
        before = path.read_bytes()

        report = linter.lint_file(path)
        self.assertEqual(report["status"], "pass")
        self.assertEqual(report["findings"], [])
        self.assertEqual(report["summary"], {"errors": 0, "warnings": 0})
        self.assertEqual(report["metrics"]["triangles"], 48)
        self.assertEqual(report["metrics"]["degenerate_triangles"], 0)
        self.assertAlmostEqual(report["metrics"]["min_y_mm"], 0.0, places=3)
        self.assertGreater(report["metrics"]["triangles_per_m2"], linter.DEFAULT_MIN_TRIANGLES_PER_M2)

        code_text, out_text, err_text = self.run_cli(str(path))
        self.assertEqual((code_text, err_text), (0, ""))
        self.assertIn("PASS", out_text)

        code_json, out_json, err_json = self.run_cli("--format", "json", str(path))
        self.assertEqual((code_json, err_json), (0, ""))
        parsed = json.loads(out_json)
        self.assertEqual(parsed["files"][0]["status"], "pass")
        self.assertEqual(path.read_bytes(), before)

    def test_base_grounding_grounded_vs_floating_vs_sunk(self):
        # Within tolerance: 0 mm, +4 mm, +5 mm exact, -15 mm, -20 mm exact.
        for y_min_m in (0.0, 0.004, 0.005, -0.015, -0.020):
            with self.subTest(y_min_m=y_min_m):
                path = self.write(f"ok_{y_min_m:.3f}.glb", _valid_prop_glb(y_min=y_min_m))
                report = linter.lint_file(path)
                self.assertEqual(report["status"], "pass", report["findings"])

        # Floating above 5 mm (> 0.005 m).
        floating = self.write("floating.glb", _valid_prop_glb(y_min=0.012))
        rep_float = linter.lint_file(floating)
        self.assertEqual(rep_float["status"], "fail")
        self.assertIn("GROUNDING_FLOATING", self.finding_codes(rep_float))
        self.assertAlmostEqual(rep_float["metrics"]["min_y_mm"], 12.0, places=1)
        code, _, _ = self.run_cli(str(floating))
        self.assertEqual(code, 1)

        # Deeply sunk below -20 mm (< -0.020 m).
        sunk = self.write("sunk.glb", _valid_prop_glb(y_min=-0.035))
        rep_sunk = linter.lint_file(sunk)
        self.assertEqual(rep_sunk["status"], "fail")
        self.assertIn("GROUNDING_SUNK", self.finding_codes(rep_sunk))
        self.assertAlmostEqual(rep_sunk["metrics"]["min_y_mm"], -35.0, places=1)

    def test_grounding_ignores_unreferenced_vertices_in_indexed_primitives(self):
        # Box floats 100 mm above ground, while an unused vertex sits at Y = 0.0 m.
        positions, normals, indices = _subdivided_box_geometry(y_min=0.100)
        positions.append((0.0, 0.0, 0.0))
        normals.append((0.0, 1.0, 0.0))
        doc, blob = _build_glb_from_meshes([
            {"name": "floating_with_stray_vert", "positions": positions, "normals": normals, "indices": indices},
        ])
        path = self.write("floating_stray_vert.glb", _pack_glb(doc, blob))
        report = linter.lint_file(path)
        self.assertEqual(report["status"], "fail")
        self.assertIn("GROUNDING_FLOATING", self.finding_codes(report))
        self.assertAlmostEqual(report["metrics"]["min_y_mm"], 100.0, places=1)
        self.assertAlmostEqual(report["metrics"]["bounds_min_m"][1], 0.1, places=4)

    def test_grounding_applies_node_transforms_and_multi_part_props(self):
        # Local y=0 lifted +25 mm by node translation -> floating.
        lifted = self.write(
            "lifted_node.glb",
            _valid_prop_glb(y_min=0.0, nodes=[{"name": "root", "mesh": 0, "translation": [0.0, 0.025, 0.0]}]),
        )
        rep_lifted = linter.lint_file(lifted)
        self.assertIn("GROUNDING_FLOATING", self.finding_codes(rep_lifted))

        # Local y=1.0 lowered -1.0 m by node translation -> grounded cleanly.
        lowered = self.write(
            "lowered_node.glb",
            _valid_prop_glb(y_min=1.0, nodes=[{"name": "root", "mesh": 0, "translation": [0.0, -1.0, 0.0]}]),
        )
        self.assertEqual(linter.lint_file(lowered)["status"], "pass")

        # Multi-part lamp post: base rests at y=0, lantern sits at y=2.0 -> overall asset is grounded.
        base_pos, base_norm, base_idx = _subdivided_box_geometry(0.5, 0.5, 0.5, y_min=0.0, subdiv=2)
        head_pos, head_norm, head_idx = _subdivided_box_geometry(0.4, 0.4, 0.4, y_min=2.0, subdiv=2)
        doc, blob = _build_glb_from_meshes([
            {"name": "lamp_base", "positions": base_pos, "normals": base_norm, "indices": base_idx},
            {"name": "lamp_head", "positions": head_pos, "normals": head_norm, "indices": head_idx},
        ])
        lamp = self.write("lamp_post.glb", _pack_glb(doc, blob))
        self.assertEqual(linter.lint_file(lamp)["status"], "pass")

    def test_degenerate_triangles_and_non_unit_normals(self):
        positions, normals, indices = _subdivided_box_geometry()
        # Append 1 collinear zero-area triangle + 1 duplicate-index triangle.
        v_base = len(positions)
        positions.extend([(0.0, 0.5, 0.0), (0.25, 0.5, 0.0), (0.5, 0.5, 0.0)])
        normals.extend([(0.0, 0.0, 0.0), (0.0, 2.5, 0.0), (0.0, 1.0, 0.0)])
        indices.extend([v_base, v_base + 1, v_base + 2, v_base, v_base, v_base + 1])

        doc, blob = _build_glb_from_meshes([
            {"name": "broken_geom", "positions": positions, "normals": normals, "indices": indices},
        ])
        path = self.write("degenerate.glb", _pack_glb(doc, blob))
        report = linter.lint_file(path)
        codes = self.finding_codes(report)
        self.assertEqual(report["status"], "fail")
        self.assertIn("DEGENERATE_TRIANGLES", codes)
        self.assertIn("NON_UNIT_NORMALS", codes)
        self.assertEqual(report["metrics"]["degenerate_triangles"], 2)
        self.assertEqual(report["metrics"]["non_unit_normals"], 2)

    def test_aspect_ratio_and_triangle_density_warnings(self):
        # Paper-thin 2.0 x 2.0 x 0.01 m panel -> aspect ratio 200:1.
        thin = self.write("paper_wall.glb", _valid_prop_glb(size_x=2.0, size_y=2.0, size_z=0.01, subdiv=4))
        rep_thin = linter.lint_file(thin)
        self.assertEqual(rep_thin["status"], "warn")
        self.assertIn("ASPECT_RATIO_EXTREME", self.finding_codes(rep_thin))

        # Bare un-subdivided 4 x 4 x 4 m blockout cube -> 12 tris / 96 m^2 = 0.125 tris/m^2.
        blockout = self.write("blockout.glb", _valid_prop_glb(size_x=4.0, size_y=4.0, size_z=4.0, subdiv=1))
        rep_low = linter.lint_file(blockout)
        self.assertEqual(rep_low["status"], "warn")
        self.assertIn("TRIANGLE_DENSITY_LOW", self.finding_codes(rep_low))
        self.assertLess(rep_low["metrics"]["triangles_per_m2"], linter.DEFAULT_MIN_TRIANGLES_PER_M2)

        # High-density threshold warning via CLI option.
        dense = self.write("dense_box.glb", _valid_prop_glb(size_x=0.2, size_y=0.2, size_z=0.2, subdiv=4))
        code, out, _ = self.run_cli("--format", "json", "--max-tris-per-m2", "50", "--warnings-as-errors", str(dense))
        self.assertEqual(code, 1)
        self.assertIn("TRIANGLE_DENSITY_HIGH", self.finding_codes(json.loads(out)["files"][0]))

    def test_flat_plastic_material_warning_and_orm_exemption(self):
        flat_plastic = [{
            "name": "blender_default_plastic",
            "pbrMetallicRoughness": {"roughnessFactor": 0.5, "metallicFactor": 0.0},
        }]
        path_warn = self.write("plastic.glb", _valid_prop_glb(materials=flat_plastic))
        rep_warn = linter.lint_file(path_warn)
        self.assertEqual(rep_warn["status"], "warn")
        self.assertEqual(self.finding_codes(rep_warn), ["MATERIAL_FLAT_PLASTIC"])

        # Warnings return exit 0 by default, exit 1 under --warnings-as-errors.
        code_ok, _, _ = self.run_cli(str(path_warn))
        code_strict, _, _ = self.run_cli("--warnings-as-errors", str(path_warn))
        self.assertEqual((code_ok, code_strict), (0, 1))

        # Same roughness/metallic WITH an ORM (metallicRoughnessTexture) passes cleanly.
        orm_mat = [{
            "name": "textured_trim",
            "pbrMetallicRoughness": {
                "roughnessFactor": 0.5,
                "metallicFactor": 0.0,
                "metallicRoughnessTexture": {"index": 0},
            },
        }]
        path_orm = self.write("with_orm.glb", _valid_prop_glb(materials=orm_mat, textures=[{}]))
        self.assertEqual(linter.lint_file(path_orm)["status"], "pass")

        # Out-of-range roughness/metallic factors fail with error.
        bad_mat = [{
            "name": "broken_pbr",
            "pbrMetallicRoughness": {"roughnessFactor": 1.4, "metallicFactor": -0.1},
        }]
        path_bad = self.write("bad_pbr.glb", _valid_prop_glb(materials=bad_mat))
        rep_bad = linter.lint_file(path_bad)
        self.assertEqual(rep_bad["status"], "fail")
        self.assertEqual(self.finding_codes(rep_bad).count("MATERIAL_FACTOR_OUT_OF_RANGE"), 2)

    def test_lod_reduction_ratios_in_file_and_external(self):
        # Good in-file LOD chain: LOD0 (192 tris) -> LOD1 (48 tris, 25%) -> LOD2 (12 tris, 25%).
        p0, n0, i0 = _subdivided_box_geometry(subdiv=4)
        p1, n1, i1 = _subdivided_box_geometry(subdiv=2)
        p2, n2, i2 = _subdivided_box_geometry(subdiv=1)
        doc_good, blob_good = _build_glb_from_meshes([
            {"name": "Column_LOD0", "node_name": "Column_LOD0", "positions": p0, "normals": n0, "indices": i0},
            {"name": "Column_LOD1", "node_name": "Column_LOD1", "positions": p1, "normals": n1, "indices": i1},
            {"name": "Column_LOD2", "node_name": "Column_LOD2", "positions": p2, "normals": n2, "indices": i2},
        ])
        good_lod = self.write("column_lods.glb", _pack_glb(doc_good, blob_good))
        rep_good = linter.lint_file(good_lod)
        self.assertEqual(rep_good["status"], "pass", rep_good["findings"])
        self.assertEqual(len(rep_good["metrics"]["lod_chains"]), 1)
        self.assertEqual(rep_good["metrics"]["lod_chains"][0]["transitions"][0]["retention_ratio"], 0.25)

        # Bad in-file LOD chain: LOD1 has the same triangle count as LOD0.
        doc_same, blob_same = _build_glb_from_meshes([
            {"name": "Arch_LOD0", "node_name": "Arch_LOD0", "positions": p1, "normals": n1, "indices": i1},
            {"name": "Arch_LOD1", "node_name": "Arch_LOD1", "positions": p1, "normals": n1, "indices": i1},
        ])
        bad_lod = self.write("arch_bad_lod.glb", _pack_glb(doc_same, blob_same))
        rep_same = linter.lint_file(bad_lod)
        self.assertEqual(rep_same["status"], "fail")
        self.assertIn("LOD_NOT_REDUCED", self.finding_codes(rep_same))

        # External --lod CLI chain: LOD0 (192 tris) -> LOD1 (48 tris) passes; LOD0 (48) -> LOD1 (48) fails.
        lod0_file = self.write("ext_lod0.glb", _valid_prop_glb(subdiv=4))
        lod1_file = self.write("ext_lod1.glb", _valid_prop_glb(subdiv=2))
        code_ok, out_ok, _ = self.run_cli("--format", "json", str(lod0_file), "--lod", str(lod1_file))
        self.assertEqual(code_ok, 0)
        self.assertEqual(json.loads(out_ok)["files"][0]["metrics"]["lod_chains"][0]["group"], "external")

        code_bad, out_bad, _ = self.run_cli("--format", "json", str(lod1_file), "--lod", str(lod1_file))
        self.assertEqual(code_bad, 1)
        self.assertIn("LOD_NOT_REDUCED", self.finding_codes(json.loads(out_bad)["files"][0]))

        # External --lod propagates fail findings (e.g. grounded LOD0 + floating LOD1 fails and tags LOD1 path).
        floating_lod1 = self.write("ext_lod1_floating.glb", _valid_prop_glb(y_min=0.050, subdiv=2))
        code_flt, out_flt, _ = self.run_cli("--format", "json", str(lod0_file), "--lod", str(floating_lod1))
        self.assertEqual(code_flt, 1)
        rep_flt = json.loads(out_flt)["files"][0]
        self.assertEqual(rep_flt["status"], "fail")
        self.assertIn("GROUNDING_FLOATING", self.finding_codes(rep_flt))
        flt_finding = next(f for f in rep_flt["findings"] if f["code"] == "GROUNDING_FLOATING")
        self.assertIn(str(floating_lod1), flt_finding["location"])
        self.assertIn(str(floating_lod1), flt_finding["message"])

        # LOD reduction too small (192 -> 144, 75% retained > 60%) and too aggressive (432 -> 12, 2.8% < 5%).
        p_mid, n_mid, i_mid = _subdivided_box_geometry(subdiv=3)  # 108 tris -> wait: 6*9*2=108
        # Build 192 -> 150 (too small) and 192 -> 6 (too aggressive) by trimming triangles cleanly.
        doc_small, blob_small = _build_glb_from_meshes([
            {"name": "Wall_LOD0", "node_name": "Wall_LOD0", "positions": p0, "normals": n0, "indices": i0},
            {"name": "Wall_LOD1", "node_name": "Wall_LOD1", "positions": p0, "normals": n0, "indices": i0[: 150 * 3]},
        ])
        rep_small = linter.lint_file(self.write("lod_small.glb", _pack_glb(doc_small, blob_small)))
        self.assertIn("LOD_REDUCTION_TOO_SMALL", self.finding_codes(rep_small))

        doc_agg, blob_agg = _build_glb_from_meshes([
            {"name": "Tower_LOD0", "node_name": "Tower_LOD0", "positions": p0, "normals": n0, "indices": i0},
            {"name": "Tower_LOD1", "node_name": "Tower_LOD1", "positions": p_mid, "normals": n_mid, "indices": i_mid[: 6 * 3]},
        ])
        rep_agg = linter.lint_file(self.write("lod_agg.glb", _pack_glb(doc_agg, blob_agg)))
        self.assertIn("LOD_REDUCTION_TOO_AGGRESSIVE", self.finding_codes(rep_agg))

    def test_interleaved_stride_non_indexed_external_bin_and_sparse_accessor(self):
        # 1. Interleaved POSITION+NORMAL (byteStride=24) with non-indexed triangles and relative .bin file.
        positions, normals, indices = _subdivided_box_geometry()
        unrolled = bytearray()
        for idx in indices:
            unrolled.extend(struct.pack("<3f3f", *positions[idx], *normals[idx]))
        bin_path = self.write("interleaved.bin", bytes(unrolled))
        vert_count = len(indices)
        gltf_doc = {
            "asset": {"version": "2.0"},
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": [{"name": "interleaved_plinth", "mesh": 0}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1}, "material": 0}]}],
            "materials": [{
                "name": "matte_stone",
                "pbrMetallicRoughness": {"roughnessFactor": 0.85, "metallicFactor": 0.0},
            }],
            "accessors": [
                {"bufferView": 0, "byteOffset": 0, "componentType": 5126, "count": vert_count, "type": "VEC3"},
                {"bufferView": 0, "byteOffset": 12, "componentType": 5126, "count": vert_count, "type": "VEC3"},
            ],
            "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": len(unrolled), "byteStride": 24}],
            "buffers": [{"uri": bin_path.name, "byteLength": len(unrolled)}],
        }
        gltf_path = self.write("interleaved.gltf", json.dumps(gltf_doc).encode("utf-8"))
        rep_int = linter.lint_file(gltf_path)
        self.assertEqual(rep_int["status"], "pass", rep_int["findings"])
        self.assertEqual(rep_int["metrics"]["triangles"], 48)

        # 2. Sparse accessor overrides vertex 0 down to y = -0.05 m -> flags GROUNDING_SUNK.
        doc_sp, base_blob = _build_glb_from_meshes([
            {"name": "sparse_prop", "positions": positions, "normals": normals, "indices": indices},
        ])
        blob_sp = bytearray(base_blob)
        while len(blob_sp) % 4:
            blob_sp.append(0)
        sp_idx_off = len(blob_sp)
        blob_sp.extend(struct.pack("<H2x", 0))
        sp_val_off = len(blob_sp)
        blob_sp.extend(struct.pack("<3f", 0.0, -0.05, 0.0))
        doc_sp["bufferViews"].append({"buffer": 0, "byteOffset": sp_idx_off, "byteLength": 2})
        doc_sp["bufferViews"].append({"buffer": 0, "byteOffset": sp_val_off, "byteLength": 12})
        doc_sp["accessors"][0]["sparse"] = {
            "count": 1,
            "indices": {"bufferView": len(doc_sp["bufferViews"]) - 2, "componentType": 5123},
            "values": {"bufferView": len(doc_sp["bufferViews"]) - 1},
        }
        doc_sp["buffers"][0]["byteLength"] = len(blob_sp)
        rep_sp = linter.lint_file(self.write("sparse_sunk.glb", _pack_glb(doc_sp, bytes(blob_sp))))
        self.assertEqual(rep_sp["status"], "fail")
        self.assertIn("GROUNDING_SUNK", self.finding_codes(rep_sp))

        # 3. Missing material warning and out-of-range material index error.
        doc_nomat, blob_nomat = _build_glb_from_meshes([
            {"name": "no_mat", "positions": positions, "normals": normals, "indices": indices, "material": None},
        ])
        rep_nomat = linter.lint_file(self.write("no_mat.glb", _pack_glb(doc_nomat, blob_nomat)))
        self.assertIn("MATERIAL_MISSING", self.finding_codes(rep_nomat))

        doc_badmat, blob_badmat = _build_glb_from_meshes([
            {"name": "bad_mat_idx", "positions": positions, "normals": normals, "indices": indices, "material": 9},
        ])
        rep_badmat = linter.lint_file(self.write("bad_mat_idx.glb", _pack_glb(doc_badmat, blob_badmat)))
        self.assertIn("MATERIAL_INDEX_OUT_OF_RANGE", self.finding_codes(rep_badmat))

    def test_gltf_data_uri_and_path_traversal_rejection(self):
        positions, normals, indices = _subdivided_box_geometry()
        doc, blob = _build_glb_from_meshes([
            {"name": "embedded_gltf", "positions": positions, "normals": normals, "indices": indices},
        ])
        doc["buffers"][0]["uri"] = "data:application/octet-stream;base64," + base64.b64encode(blob).decode("ascii")
        gltf_ok = self.write("ok.gltf", json.dumps(doc).encode("utf-8"))
        self.assertEqual(linter.lint_file(gltf_ok)["status"], "pass")

        doc["buffers"][0]["uri"] = "../secret.bin"
        gltf_escape = self.write("escape.gltf", json.dumps(doc).encode("utf-8"))
        rep_escape = linter.lint_file(gltf_escape)
        self.assertEqual(rep_escape["status"], "error")
        self.assertIn("escapes", rep_escape["findings"][0]["message"])

    def test_malformed_glb_and_invalid_inputs_return_structured_errors(self):
        good = _valid_prop_glb()
        json_len = struct.unpack_from("<I", good, 12)[0]
        malformed_cases = (
            ("empty.glb", b"", "empty"),
            ("short.glb", b"glTF\x02\x00", "truncated"),
            ("bad_magic.glb", b"NOPE" + good[4:], "magic"),
            ("bad_ver.glb", good[:4] + struct.pack("<I", 1) + good[8:], "version"),
            ("bad_len.glb", good + b"\x00\x00\x00\x00", "header says"),
            ("bad_align.glb", good[:12] + struct.pack("<I", json_len - 1) + good[16:], "multiple of 4"),
            ("no_json.glb", good[:16] + b"BIN\x00" + good[20:], "not JSON"),
            ("bad_json.gltf", b"{not valid json", "invalid"),
            ("nan_json.gltf", b'{"asset":{"version":"2.0"},"a":NaN}', "NaN"),
            ("dup_key.gltf", b'{"asset":{"version":"2.0"},"asset":{"version":"2.0"}}', "repeats"),
            ("wrong_ext.obj", b"v 0 0 0\n", "Unsupported"),
        )
        for name, data, expected in malformed_cases:
            with self.subTest(name=name):
                path = self.write(name, data)
                report = linter.lint_file(path)
                self.assertEqual(report["status"], "error")
                self.assertEqual(self.finding_codes(report), ["CONTAINER_INVALID"])
                self.assertIn(expected, report["findings"][0]["message"])
                code, out, _ = self.run_cli("--format", "json", str(path))
                self.assertEqual(code, 2)
                self.assertEqual(json.loads(out)["files"][0]["status"], "error")

        # Missing file and max-bytes cap.
        missing_rep = linter.lint_file(self.root / "missing.glb")
        self.assertEqual(missing_rep["status"], "error")
        too_big = self.write("capped.glb", good)
        cap_rep = linter.lint_file(too_big, max_bytes=64)
        self.assertEqual(cap_rep["status"], "error")
        self.assertIn("exceeds", cap_rep["findings"][0]["message"])

        # Non-finite vertex coordinates.
        pos, norm, idx = _subdivided_box_geometry()
        pos[0] = (float("nan"), 0.0, 0.0)
        doc_nan, blob_nan = _build_glb_from_meshes([{"positions": pos, "normals": norm, "indices": idx}])
        nan_path = self.write("nan_vert.glb", _pack_glb(doc_nan, blob_nan))
        rep_nan = linter.lint_file(nan_path)
        self.assertEqual(rep_nan["status"], "fail")
        self.assertIn("NON_FINITE_POSITION", self.finding_codes(rep_nan))

        # Node cycle protection.
        doc_cyc, blob_cyc = _build_glb_from_meshes(
            [{"positions": _subdivided_box_geometry()[0], "indices": _subdivided_box_geometry()[2]}],
            nodes=[{"mesh": 0, "children": [0]}],
            scenes=[{"nodes": [0]}],
        )
        cyc_path = self.write("cycle.glb", _pack_glb(doc_cyc, blob_cyc))
        rep_cyc = linter.lint_file(cyc_path)
        self.assertEqual(rep_cyc["status"], "error")
        self.assertIn("cycle", rep_cyc["findings"][0]["message"].lower())

    def test_cli_read_only_guards_and_json_out(self):
        prop = self.write("guard.glb", _valid_prop_glb())
        out_json = self.root / "report.json"

        # --json-out writes once and refuses overwrite.
        code, _, _ = self.run_cli(str(prop), "--json-out", str(out_json))
        self.assertEqual(code, 0)
        self.assertEqual(json.loads(out_json.read_text("utf-8"))["files"][0]["status"], "pass")

        code_exists, _, err_exists = self.run_cli(str(prop), "--json-out", str(out_json))
        self.assertEqual(code_exists, 2)
        self.assertTrue(err_exists)

        # Write-like flags and asset --json-out targets are refused by argparse.
        for bad_args in (
            ["--fix", str(prop)],
            ["--output", str(self.root / "x.glb"), str(prop)],
            ["--json-out", str(self.root / "x.glb"), str(prop)],
        ):
            with self.subTest(bad_args=bad_args):
                with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as ctx:
                    linter.main(bad_args)
                self.assertEqual(ctx.exception.code, 2)

    def test_implicit_zero_accessor_enforces_expanded_byte_cap(self):
        # Single huge implicit-zero accessor (no bufferView): 100M VEC3 floats = 1.2 GB.
        base_mat = [{"pbrMetallicRoughness": {"roughnessFactor": 0.85, "metallicFactor": 0.0}}]
        huge_doc = {
            "asset": {"version": "2.0"},
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": [{"name": "oom_node", "mesh": 0}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "material": 0}]}],
            "materials": base_mat,
            "accessors": [
                {"componentType": 5126, "count": 100_000_000, "type": "VEC3"},
            ],
        }
        huge_path = self.write("huge_zero.gltf", json.dumps(huge_doc).encode("utf-8"))
        rep_huge = linter.lint_file(huge_path)
        self.assertEqual(rep_huge["status"], "error")
        self.assertEqual(self.finding_codes(rep_huge), ["CONTAINER_INVALID"])
        self.assertIn("expanded byte limit", rep_huge["findings"][0]["message"])

        # Cumulative cap across two implicit-zero accessors exceeding max_bytes.
        # Each VEC3 float accessor with count=100 is 1,200 bytes; two = 2,400 > 2,000.
        cum_doc = {
            "asset": {"version": "2.0"},
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": [{"name": "cum_node", "mesh": 0}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1}, "material": 0}]}],
            "materials": base_mat,
            "accessors": [
                {"componentType": 5126, "count": 100, "type": "VEC3"},
                {"componentType": 5126, "count": 100, "type": "VEC3"},
            ],
        }
        cum_path = self.write("cum_zero.gltf", json.dumps(cum_doc).encode("utf-8"))
        rep_cum = linter.lint_file(cum_path, max_bytes=2_000)
        self.assertEqual(rep_cum["status"], "error")
        self.assertIn("expanded byte limit", rep_cum["findings"][0]["message"])

        # Implicit-zero accessor with non-zero byteOffset is rejected.
        bad_off_doc = {
            "asset": {"version": "2.0"},
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": [{"name": "bad_off", "mesh": 0}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "material": 0}]}],
            "materials": base_mat,
            "accessors": [
                {"componentType": 5126, "count": 3, "type": "VEC3", "byteOffset": 12},
            ],
        }
        bad_off_path = self.write("zero_offset.gltf", json.dumps(bad_off_doc).encode("utf-8"))
        rep_off = linter.lint_file(bad_off_path)
        self.assertEqual(rep_off["status"], "error")
        self.assertIn("byteOffset", rep_off["findings"][0]["message"])

    def test_dag_fanout_and_multi_parent_nodes_rejected(self):
        pos, norm, idx = _subdivided_box_geometry()
        # Exponential fan-out DAG: 20 nodes where each lists the next node twice (2^19 visits).
        exp_nodes = [{"children": [i + 1, i + 1]} for i in range(19)]
        exp_nodes.append({"name": "leaf", "mesh": 0})
        doc_exp, blob_exp = _build_glb_from_meshes(
            [{"positions": pos, "normals": norm, "indices": idx}],
            nodes=exp_nodes,
            scenes=[{"nodes": [0]}],
        )
        rep_exp = linter.lint_file(self.write("exp_dag.glb", _pack_glb(doc_exp, blob_exp)))
        self.assertEqual(rep_exp["status"], "error")
        self.assertEqual(self.finding_codes(rep_exp), ["CONTAINER_INVALID"])
        self.assertIn("multiple parents", rep_exp["findings"][0]["message"])

        # Diamond DAG: node 0 -> [1, 2], both 1 and 2 -> [3].
        diamond_nodes = [
            {"children": [1, 2]},
            {"children": [3]},
            {"children": [3]},
            {"mesh": 0},
        ]
        doc_dia, blob_dia = _build_glb_from_meshes(
            [{"positions": pos, "normals": norm, "indices": idx}],
            nodes=diamond_nodes,
            scenes=[{"nodes": [0]}],
        )
        rep_dia = linter.lint_file(self.write("diamond_dag.glb", _pack_glb(doc_dia, blob_dia)))
        self.assertEqual(rep_dia["status"], "error")
        self.assertIn("multiple parents", rep_dia["findings"][0]["message"])

        # Duplicate root in scenes[0].nodes and non-root in scenes[0].nodes.
        doc_dup_root, blob_dup_root = _build_glb_from_meshes(
            [{"positions": pos, "normals": norm, "indices": idx}],
            nodes=[{"mesh": 0}],
            scenes=[{"nodes": [0, 0]}],
        )
        rep_dup_root = linter.lint_file(self.write("dup_root.glb", _pack_glb(doc_dup_root, blob_dup_root)))
        self.assertEqual(rep_dup_root["status"], "error")
        self.assertIn("repeats", rep_dup_root["findings"][0]["message"])

        doc_non_root, blob_non_root = _build_glb_from_meshes(
            [{"positions": pos, "normals": norm, "indices": idx}],
            nodes=[{"children": [1]}, {"mesh": 0}],
            scenes=[{"nodes": [0, 1]}],
        )
        rep_non_root = linter.lint_file(self.write("non_root.glb", _pack_glb(doc_non_root, blob_non_root)))
        self.assertEqual(rep_non_root["status"], "error")
        self.assertIn("non-root", rep_non_root["findings"][0]["message"])

    def test_sparse_accessor_rejects_non_monotonic_indices_and_hidden_non_finite_base(self):
        pos, norm, idx = _subdivided_box_geometry()

        def build_sparse_glb(
            sparse_indices: list[int],
            sparse_values: list[tuple[float, float, float]],
            base_positions: list[tuple[float, float, float]] | None = None,
        ) -> bytes:
            doc_sp, base_blob = _build_glb_from_meshes([
                {
                    "name": "sparse_case",
                    "positions": base_positions if base_positions is not None else pos,
                    "normals": norm,
                    "indices": idx,
                },
            ])
            blob_sp = bytearray(base_blob)
            while len(blob_sp) % 4:
                blob_sp.append(0)
            idx_off = len(blob_sp)
            idx_bytes = struct.pack(f"<{len(sparse_indices)}H", *sparse_indices)
            blob_sp.extend(idx_bytes)
            while len(blob_sp) % 4:
                blob_sp.append(0)
            val_off = len(blob_sp)
            val_flat = [c for v in sparse_values for c in v]
            val_bytes = struct.pack(f"<{len(val_flat)}f", *val_flat)
            blob_sp.extend(val_bytes)
            doc_sp["bufferViews"].append({"buffer": 0, "byteOffset": idx_off, "byteLength": len(idx_bytes)})
            doc_sp["bufferViews"].append({"buffer": 0, "byteOffset": val_off, "byteLength": len(val_bytes)})
            doc_sp["accessors"][0]["sparse"] = {
                "count": len(sparse_indices),
                "indices": {"bufferView": len(doc_sp["bufferViews"]) - 2, "componentType": 5123},
                "values": {"bufferView": len(doc_sp["bufferViews"]) - 1},
            }
            doc_sp["buffers"][0]["byteLength"] = len(blob_sp)
            return _pack_glb(doc_sp, bytes(blob_sp))

        # Duplicate sparse index [0, 0] and decreasing sparse indices [2, 1].
        for label, bad_indices in (("dup", [0, 0]), ("desc", [2, 1])):
            with self.subTest(label=label):
                data = build_sparse_glb(bad_indices, [(0.0, 0.0, 0.0), (0.0, 0.1, 0.0)])
                rep = linter.lint_file(self.write(f"sparse_{label}.glb", data))
                self.assertEqual(rep["status"], "error")
                self.assertEqual(self.finding_codes(rep), ["CONTAINER_INVALID"])
                self.assertIn("strictly increasing", rep["findings"][0]["message"])

        # Base buffer contains NaN at index 0, masked by a finite sparse override.
        nan_pos = list(pos)
        nan_pos[0] = (float("nan"), 0.0, 0.0)
        data_nan = build_sparse_glb([0], [(0.0, 0.0, 0.0)], base_positions=nan_pos)
        rep_nan = linter.lint_file(self.write("sparse_hidden_nan.glb", data_nan))
        self.assertEqual(rep_nan["status"], "error")
        self.assertEqual(self.finding_codes(rep_nan), ["CONTAINER_INVALID"])
        self.assertIn("non-finite", rep_nan["findings"][0]["message"])

        # Base buffer contains +inf at index 1, masked by a finite sparse override.
        inf_pos = list(pos)
        inf_pos[1] = (0.0, float("inf"), 0.0)
        data_inf = build_sparse_glb([1], [(0.0, 0.0, 0.0)], base_positions=inf_pos)
        rep_inf = linter.lint_file(self.write("sparse_hidden_inf.glb", data_inf))
        self.assertEqual(rep_inf["status"], "error")
        self.assertIn("non-finite", rep_inf["findings"][0]["message"])

    def test_buffer_uri_nul_byte_returns_container_error(self):
        pos, norm, idx = _subdivided_box_geometry()
        doc, _ = _build_glb_from_meshes([{"positions": pos, "normals": norm, "indices": idx}])
        for name, bad_uri in (("pct_nul.gltf", "evil%00.bin"), ("raw_nul.gltf", "evil\x00.bin")):
            with self.subTest(name=name):
                doc["buffers"][0]["uri"] = bad_uri
                path = self.write(name, json.dumps(doc).encode("utf-8"))
                report = linter.lint_file(path)
                self.assertEqual(report["status"], "error")
                self.assertEqual(self.finding_codes(report), ["CONTAINER_INVALID"])
                self.assertIn("NUL", report["findings"][0]["message"])
                code, _, _ = self.run_cli("--format", "json", str(path))
                self.assertEqual(code, 2)

    def test_material_base_color_and_emissive_factor_validation(self):
        # Valid baseColorFactor and emissiveFactor pass cleanly.
        valid_mat = [{
            "name": "lantern_stone",
            "emissiveFactor": [0.0, 0.25, 0.1],
            "pbrMetallicRoughness": {
                "baseColorFactor": [0.5, 0.5, 0.5, 1.0],
                "roughnessFactor": 0.85,
                "metallicFactor": 0.0,
            },
        }]
        self.assertEqual(
            linter.lint_file(self.write("valid_factors.glb", _valid_prop_glb(materials=valid_mat)))["status"],
            "pass",
        )

        cases = (
            ("base_gt_1", [{"pbrMetallicRoughness": {"baseColorFactor": [1.2, 0.5, 0.5, 1.0], "roughnessFactor": 0.8}}], 1),
            ("base_neg", [{"pbrMetallicRoughness": {"baseColorFactor": [0.5, -0.1, 0.5, 1.0], "roughnessFactor": 0.8}}], 1),
            ("base_len", [{"pbrMetallicRoughness": {"baseColorFactor": [0.5, 0.5, 0.5], "roughnessFactor": 0.8}}], 1),
            ("emissive_gt_1", [{"emissiveFactor": [0.0, 1.5, 0.0], "pbrMetallicRoughness": {"roughnessFactor": 0.8}}], 1),
            ("emissive_neg", [{"emissiveFactor": [-0.2, 0.0, 0.0], "pbrMetallicRoughness": {"roughnessFactor": 0.8}}], 1),
            ("emissive_len", [{"emissiveFactor": [0.5, 0.5], "pbrMetallicRoughness": {"roughnessFactor": 0.8}}], 1),
            (
                "both_bad",
                [{
                    "emissiveFactor": [2.0, 0.0, 0.0],
                    "pbrMetallicRoughness": {"baseColorFactor": [0.5, 0.5, 0.5, 2.0], "roughnessFactor": 0.8},
                }],
                2,
            ),
        )
        for label, mats, expected_count in cases:
            with self.subTest(label=label):
                rep = linter.lint_file(self.write(f"mat_{label}.glb", _valid_prop_glb(materials=mats)))
                self.assertEqual(rep["status"], "fail")
                self.assertEqual(self.finding_codes(rep).count("MATERIAL_FACTOR_OUT_OF_RANGE"), expected_count)

    def test_deep_single_parent_node_chain_uses_iterative_traversal(self):
        pos, norm, idx = _subdivided_box_geometry()
        chain_len = 1_501
        nodes = [{"children": [i + 1], "translation": [0.001, 0.0, 0.0]} for i in range(chain_len - 1)]
        nodes.append({"name": "deep_leaf", "mesh": 0})
        doc, blob = _build_glb_from_meshes(
            [{"name": "deep_prop", "positions": pos, "normals": norm, "indices": idx}],
            nodes=nodes,
            scenes=[{"nodes": [0]}],
        )
        deep_path = self.write("deep_chain_1501.glb", _pack_glb(doc, blob))
        report = linter.lint_file(deep_path)
        self.assertEqual(report["status"], "pass", report["findings"])
        self.assertEqual(report["metrics"]["triangles"], 48)
        # Default box has size_x=0.8 (x in [-0.4, +0.4]); 1,500 steps of +0.001 m shifts min.x to +1.1 m.
        self.assertAlmostEqual(report["metrics"]["bounds_min_m"][0], 1.1, places=3)
        self.assertAlmostEqual(report["metrics"]["min_y_mm"], 0.0, places=2)

    def test_aliased_buffer_view_accessors_bounded_by_max_bytes(self):
        pos, norm, idx = _subdivided_box_geometry()
        base_doc, base_blob = _build_glb_from_meshes(
            [{"name": "aliased_prop", "positions": pos, "normals": norm, "indices": idx}],
        )
        # Accessor 0 is POSITION (VEC3 float, len(pos) * 12 bytes = 648 bytes).
        pos_acc_template = dict(base_doc["accessors"][0])
        pos_bytes = pos_acc_template["count"] * 12

        # 1. 30 distinct aliased accessors pointing at the same POSITION bufferView.
        aliased_doc = json.loads(json.dumps(base_doc))
        aliased_prims = []
        base_prim = aliased_doc["meshes"][0]["primitives"][0]
        for k in range(30):
            if k == 0:
                acc_idx = 0
            else:
                acc_idx = len(aliased_doc["accessors"])
                aliased_doc["accessors"].append(dict(pos_acc_template))
            aliased_prims.append({
                "attributes": {"POSITION": acc_idx, "NORMAL": base_prim["attributes"]["NORMAL"]},
                "indices": base_prim["indices"],
                "material": base_prim["material"],
            })
        aliased_doc["meshes"][0]["primitives"] = aliased_prims
        aliased_glb = _pack_glb(aliased_doc, base_blob)

        # Budget sits comfortably above file size, but well below 30 * pos_bytes.
        budget = len(aliased_glb) + 4 * pos_bytes
        self.assertLess(budget, 30 * pos_bytes)
        aliased_path = self.write("aliased_30.glb", aliased_glb)
        rep_aliased = linter.lint_file(aliased_path, max_bytes=budget)
        self.assertEqual(rep_aliased["status"], "error")
        self.assertEqual(self.finding_codes(rep_aliased), ["CONTAINER_INVALID"])
        self.assertIn("expanded byte limit", rep_aliased["findings"][0]["message"])

        # 2. 30 primitives sharing the SAME cached accessor index stay within budget and pass.
        shared_doc = json.loads(json.dumps(base_doc))
        shared_doc["meshes"][0]["primitives"] = [dict(base_prim) for _ in range(30)]
        shared_path = self.write("shared_30.glb", _pack_glb(shared_doc, base_blob))
        rep_shared = linter.lint_file(shared_path, max_bytes=budget)
        self.assertEqual(rep_shared["status"], "pass", rep_shared["findings"])
        self.assertEqual(rep_shared["metrics"]["primitives"], 30)


if __name__ == "__main__":
    unittest.main()
