"""No private input required. Exercise the actual little-endian v1 exporter."""
import hashlib
import json
from pathlib import Path
import runpy
import struct
import tempfile
import unittest
from unittest import mock

exporter = runpy.run_path(str(Path(__file__).with_name("export_secondary.py")))
NAMES = exporter["NAMES"]
compare = runpy.run_path(str(Path(__file__).with_name("compare_motion.py")))["compare"]


def capture(enabled):
    traces = {str(i): dict(anchors=[], rotations=[], flex_mm=[], gpu=[[], [0., 0., 0.]],
                           contacts=dict(hits=list(range(1, 7)) if enabled else [0]*6),
                           gpu_gap_mm=1. if enabled else -7.,
                           gpu_inward_mm=9. if enabled else -1.) for i in range(121, 1321)}
    regional = dict(table_sha256="table", manifest_sha256="manifest", traces=traces,
                    minimum_body_gpu_gap_mm=1., unverified_sweeps=0,
                    pair_hits=[1200*i for i in range(1, 7)] if enabled else [0]*6, cloth=None)
    return dict(failure=None, secondary="xpbd", regional_contacts=enabled, seed=42,
                build_sha="test", avatar_sha256="fixture", build_dirty=False, render_hz=60,
                samples=[dict(tick=i, replay_digest=str(i)) for i in range(121, 1321)],
                atlas_digest="atlas", skipped_ticks=0, regional=regional)


def fixture(weights=None, extra=None, copies=1):
    buf = bytearray()
    views, accessors = [], []

    def add(kind, fmt, values):
        raw = struct.pack("<" + fmt * len(values), *values)
        views.append(dict(buffer=0, byteOffset=len(buf), byteLength=len(raw)))
        buf.extend(raw)
        accessors.append(dict(bufferView=len(views)-1, type=kind,
                              count=len(values)//(3 if kind == "VEC3" else 1),
                              componentType=5126 if fmt == "f" else 5125))
        return len(views)-1

    attrs = dict(POSITION=add("VEC3", "f", [0,0,0, 1,0,0, 0,1,0, 0,0,0]))
    masks = {k: "_M" + str(i) for i, k in enumerate(NAMES)}
    for i, name in enumerate(masks.values()):
        attrs[name] = add("SCALAR", "f", weights if i == 0 and weights else [.7,.3,0,.7])
    prim = dict(attributes=attrs, indices=add("SCALAR","I",[0,1,2,3,1,2]), material=0)
    prims = [prim]
    if extra:
        # A second primitive welded to vertices 1 and 0 of the first.
        more = dict(POSITION=add("VEC3", "f", [1,0,0, 0,0,0, 0,2,0]))
        for name in masks.values():
            more[name] = add("SCALAR", "f", extra)
        prims.append(dict(attributes=more, indices=add("SCALAR","I",[0,1,2]), material=1))
    mesh = dict(primitives=prims, extras=dict(softTissueMasks=masks))
    bones = {k:dict(node=i) for i,k in enumerate(["chest","hips","leftUpperLeg","rightUpperLeg","spine"])}
    doc = dict(nodes=[{} for _ in bones]+[dict(mesh=0,skin=0)]*copies, meshes=[mesh],
               skins=[dict(joints=list(range(5)))], buffers=[dict(byteLength=len(buf))],
               accessors=accessors, bufferViews=views,
               extensions=dict(VRMC_vrm=dict(humanoid=dict(humanBones=bones))))
    raw = json.dumps(doc).encode()
    raw += b" " * (-len(raw)%4)
    return struct.pack("<4sIIII", b"glTF", 2, 28+len(raw)+len(buf), len(raw), 0x4e4f534a) + raw + struct.pack("<II",len(buf),0x004e4942) + buf


class Secondary(unittest.TestCase):
    def test_round_trip(self):
        data = fixture()
        manifest, table = exporter["export"](data)
        self.assertEqual(manifest["avatar_sha256"], hashlib.sha256(data).hexdigest())
        self.assertEqual(manifest["table_sha256"], hashlib.sha256(table).hexdigest())
        self.assertEqual(manifest["bytes"], len(table))
        self.assertEqual(len(manifest["regions"]), 9)
        for region in manifest["regions"]:
            for tet in region["tets"]:
                self.assertGreater(tet["volume"], 0)
                self.assertAlmostEqual(exporter["volume"](region["points"], tet["ids"]), tet["volume"])
        rows, offset = [], 0
        for i in range(4):
            source, count = struct.unpack_from("<II", table, offset)
            offset += 8
            row = list(struct.iter_unpack("<Ifff", table[offset:offset+count*16]))
            offset += count*16
            self.assertLessEqual(sum(w for _, w, _, _ in row), 1.0000001)
            self.assertEqual(source, i if i < 3 else 0)
            rows.append(row)
        self.assertEqual(rows[0], rows[3])
        self.assertFalse(rows[2])
        self.assertEqual(offset, len(table))

    def test_paired_contact_totals(self):
        on, off = capture(True), capture(False)
        self.assertEqual(compare(on, off)[720]["indent_mm"], 10.)
        for run in (on, off):
            regional = run["regional"]
            totals = regional["pair_hits"]
            for invalid in ([], totals[:-1], totals + [1], [float(n) for n in totals]):
                regional["pair_hits"] = invalid
                with self.assertRaisesRegex(ValueError, "contact totals mismatch"):
                    compare(on, off)
            regional["pair_hits"] = totals
            last = regional["traces"]["1320"]["contacts"]
            hits = last["hits"]
            for i in range(6):
                hits[i] += 1
                with self.assertRaisesRegex(ValueError, "contact totals mismatch"):
                    compare(on, off)
                hits[i] -= 1
            for invalid in ([], [True]*6, [-1]*6, [1.0]*6, [2**32]*6):
                last["hits"] = invalid
                with self.assertRaisesRegex(ValueError, "invalid contact counts at 1320"):
                    compare(on, off)
            last["hits"] = hits
        for trace in on["regional"]["traces"].values():
            trace["contacts"]["hits"][5] = 0
        on["regional"]["pair_hits"][5] = 0
        with self.assertRaisesRegex(ValueError, "missing contact pair"):
            compare(on, off)

    def test_paired_contact_gate_checks_replay_and_measured_gap(self):
        on, off = capture(True), capture(False)
        self.assertEqual(compare(on, off)[680]["indent_mm"], 10.)
        for run in (on, off):
            run["regional"]["cloth"] = dict(min_cloth_body_gap_mm=1.)
            for trace in run["regional"]["traces"].values():
                trace["cloth_body_gap_mm"] = 1.
        self.assertEqual(compare(on, off)[680]["indent_mm"], 10.)
        for run in (on, off):
            for invalid in (None, float("nan"), float("inf"), -0.01, 1.1):
                run["regional"]["cloth"]["min_cloth_body_gap_mm"] = invalid
                with self.assertRaisesRegex(ValueError, "invalid minimum cloth clearance"):
                    compare(on, off)
            run["regional"]["cloth"]["min_cloth_body_gap_mm"] = 1.
        on["regional"]["traces"]["450"]["cloth_body_gap_mm"] = -0.01
        with self.assertRaisesRegex(ValueError, "cloth penetration"):
            compare(on, off)
        on, off = capture(True), capture(False)
        off["regional"]["traces"]["680"]["gpu_inward_mm"] = 3.
        with self.assertRaisesRegex(ValueError, "indentation"):
            compare(on, off)
        off = capture(False)
        off["regional"]["manifest_sha256"] = "changed-travel"
        with self.assertRaisesRegex(ValueError, "manifest mismatch"):
            compare(on, off)
        off = capture(False)
        off["samples"][50]["replay_digest"] = "different"
        with self.assertRaisesRegex(ValueError, "replay"):
            compare(on, off)
        on["regional"]["traces"]["690"]["gpu_gap_mm"] = -1.
        with self.assertRaisesRegex(ValueError, "penetration"):
            compare(on, capture(False))

    def test_extra_primitives_follow_the_first_part_in_one_table(self):
        legacy, first = exporter["export"](fixture())
        self.assertNotIn("extra_parts", legacy)
        manifest, table = exporter["export"](fixture(extra=[.3, .7, 0]))
        self.assertEqual(manifest["regions"], legacy["regions"])
        self.assertEqual(manifest["bytes"], len(table))
        self.assertEqual(table[:len(first)], first)
        [part] = manifest["extra_parts"]
        self.assertEqual(set(part), {"vertex_sha256", "index_sha256", "node", "mesh",
                                     "primitive", "skin", "material", "vertices"})
        self.assertEqual((part["node"], part["primitive"], part["material"], part["vertices"]),
                         (5, 1, 1, 3))
        # Welded vertices repeat the first part's rows. Source indices restart.
        size = 8 + 9*16
        extra = table[len(first):]
        self.assertEqual(struct.unpack_from("<II", extra), (0, 9))
        self.assertEqual(extra[8:size], table[size+8:2*size])
        self.assertEqual(struct.unpack_from("<II", extra, size), (1, 9))
        self.assertEqual(extra[size+8:2*size], table[8:size])
        self.assertEqual(extra[2*size:], struct.pack("<II", 2, 0))

    def test_parts_reject_a_torn_seam(self):
        with self.assertRaises(ValueError):
            exporter["export"](fixture(extra=[.3, .05, 0]))

    def test_total_vertex_limit_applies_before_a_part_is_expanded(self):
        # Two nodes reference one four-vertex mesh.
        data = fixture(copies=2)
        spy = mock.Mock(wraps=struct)
        limits = exporter["export"].__globals__
        with mock.patch.dict(limits, MAX_VERTICES=8):
            manifest, _ = exporter["export"](data)
            self.assertEqual(len(manifest["extra_parts"]), 1)
        with mock.patch.dict(limits, MAX_VERTICES=7, struct=spy):
            with self.assertRaises(ValueError):
                exporter["export"](data)
        # Positions, indices and nine masks of the first part only.
        self.assertEqual(spy.iter_unpack.call_count, 11)

    def test_oversized_manifest_leaves_both_sidecars_untouched(self):
        cap = 128 * 1024
        with tempfile.TemporaryDirectory() as folder:
            avatar = Path(folder) / "avatar.vrm"
            table, text = [avatar.with_suffix(".secondary" + s) for s in (".bin", ".json")]
            pad = cap - len(json.dumps(dict(pad=""), indent=2))
            exporter["save"](avatar, dict(pad="x" * pad), b"old")
            self.assertEqual((text.stat().st_size, table.read_bytes()), (cap, b"old"))
            before = text.read_bytes()
            with self.assertRaisesRegex(ValueError, "over the 131072 byte limit"):
                exporter["save"](avatar, dict(pad="x" * (pad + 1)), b"new")
            # The command line takes the same path with many small primitives.
            avatar.write_bytes(fixture(copies=600))
            script = str(Path(__file__).with_name("export_secondary.py"))
            with mock.patch("sys.argv", [script, str(avatar)]):
                with self.assertRaisesRegex(ValueError, "over the 131072 byte limit"):
                    runpy.run_path(script, run_name="__main__")
            self.assertEqual((text.read_bytes(), table.read_bytes()), (before, b"old"))

    def test_some_part_must_cover_every_region(self):
        with self.assertRaises(ValueError):
            exporter["export"](fixture([0, 0, 0, 0]))

    def test_malformed_masks(self):
        for row in [[1,1,1], [1,0,0,.5], [1,float("nan"),1,1], [-1,0,1,-1], [2,1,1,2]]:
            with self.subTest(row=row), self.assertRaises(ValueError):
                exporter["export"](fixture(row))

    def test_truncated_binary(self):
        with self.assertRaises(ValueError):
            exporter["export"](fixture()[:-1])

    def test_subnormal_normalizes_to_zero_before_packing(self):
        table = exporter["pack"]([(0,0,0)], [[2**-149], [1.], [1.]],
                                 [((0,0), (1,1))] * 3)
        self.assertEqual(struct.unpack_from("<II", table), (0, 2))
        self.assertEqual([w for _, w, _, _ in struct.iter_unpack("<Ifff", table[8:])], [.5, .5])

    def test_mirror_reverses_winding_and_surface_coordinate(self):
        manifest, table = exporter["export"](fixture())
        left, right = manifest["regions"][:2]
        for j in range(8):
            self.assertEqual(left["points"][j], right["points"][j ^ 1])
        _, _, u, v = struct.unpack_from("<Ifff", table, 8)
        _, _, other_u, other_v = struct.unpack_from("<Ifff", table, 24)
        self.assertAlmostEqual(u + other_u, 1.)
        self.assertEqual(v, other_v)

    def test_export_supports_u8_and_u16_indices_with_u32_digest_parity(self):
        ref_manifest, ref_table = exporter["export"](fixture())
        for ct, fmt in ((5121, "B"), (5123, "H")):
            with self.subTest(index_ct=ct):
                buf = bytearray()
                views, accessors = [], []

                def add(kind, code, comp_type, values):
                    raw = struct.pack("<" + code * len(values), *values)
                    views.append(dict(buffer=0, byteOffset=len(buf), byteLength=len(raw)))
                    buf.extend(raw + bytes(-len(raw) % 4))
                    accessors.append(dict(bufferView=len(views) - 1, type=kind,
                                          count=len(values) // (3 if kind == "VEC3" else 1),
                                          componentType=comp_type))
                    return len(views) - 1

                attrs = dict(POSITION=add("VEC3", "f", 5126, [0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0]))
                masks = {k: "_M" + str(i) for i, k in enumerate(NAMES)}
                for name in masks.values():
                    attrs[name] = add("SCALAR", "f", 5126, [.7, .3, 0, .7])
                prim = dict(attributes=attrs, indices=add("SCALAR", fmt, ct, [0, 1, 2, 3, 1, 2]), material=0)
                mesh = dict(primitives=[prim], extras=dict(softTissueMasks=masks))
                bones = {k: dict(node=i) for i, k in enumerate(["chest", "hips", "leftUpperLeg", "rightUpperLeg", "spine"])}
                doc = dict(nodes=[{} for _ in bones] + [dict(mesh=0, skin=0)], meshes=[mesh],
                           skins=[dict(joints=list(range(5)))], buffers=[dict(byteLength=len(buf))],
                           accessors=accessors, bufferViews=views,
                           extensions=dict(VRMC_vrm=dict(humanoid=dict(humanBones=bones))))
                raw = json.dumps(doc).encode()
                raw += b" " * (-len(raw) % 4)
                glb_bytes = (struct.pack("<4sIIII", b"glTF", 2, 28 + len(raw) + len(buf), len(raw), 0x4e4f534a)
                             + raw + struct.pack("<II", len(buf), 0x004e4942) + buf)
                manifest, table = exporter["export"](glb_bytes)
                self.assertEqual(manifest["index_sha256"], ref_manifest["index_sha256"])
                self.assertEqual(table, ref_table)

    def test_export_rejects_empty_indices_strict_weight_bound_dag_and_bad_glb(self):
        # Soft weight > 1.0 (even 1.000005) must now be rejected.
        with self.assertRaises(ValueError):
            exporter["export"](fixture([1.000005, 0.0, 0.0, 1.000005]))

        # Empty indices (count == 0) must be rejected.
        data = fixture()
        json_len = struct.unpack_from("<I", data, 12)[0]
        doc = json.loads(data[20:20 + json_len])
        bin_bytes = data[28 + json_len:]

        def repack(edited_doc, raw_json=None):
            text = raw_json if raw_json is not None else json.dumps(edited_doc).encode()
            text += b" " * (-len(text) % 4)
            return (struct.pack("<4sIIII", b"glTF", 2, 28 + len(text) + len(bin_bytes), len(text), 0x4e4f534a)
                    + text + struct.pack("<II", len(bin_bytes), 0x004e4942) + bin_bytes)

        empty_idx = json.loads(json.dumps(doc))
        idx_acc = empty_idx["meshes"][0]["primitives"][0]["indices"]
        empty_idx["accessors"][idx_acc]["count"] = 0
        with self.assertRaises(ValueError):
            exporter["export"](repack(empty_idx))

        # Multi-parent DAG node must be rejected.
        dag = json.loads(json.dumps(doc))
        dag["nodes"][0]["children"] = [2]
        dag["nodes"][1]["children"] = [2]
        with self.assertRaises(ValueError):
            exporter["export"](repack(dag))

        # Duplicate JSON key must be rejected.
        raw_doc = json.dumps(doc).encode()
        dup_json = raw_doc[:-1] + b',"dup":1,"dup":2}'
        with self.assertRaises(ValueError):
            exporter["export"](repack(doc, raw_json=dup_json))

        # buffers[0].byteLength mismatch must be rejected.
        bad_buf = json.loads(json.dumps(doc))
        bad_buf["buffers"][0]["byteLength"] = 4
        with self.assertRaises(ValueError):
            exporter["export"](repack(bad_buf))

    def test_save_rolls_back_bin_on_json_replace_failure(self):
        import os as real_os
        with tempfile.TemporaryDirectory() as folder:
            avatar = Path(folder) / "avatar.vrm"
            bin_path = avatar.with_suffix(".secondary.bin")
            json_path = avatar.with_suffix(".secondary.json")
            exporter["save"](avatar, {"version": 1, "table_sha256": hashlib.sha256(b"old-bin").hexdigest()}, b"old-bin")
            old_json = json_path.read_bytes()

            real_replace = real_os.replace
            calls = []

            def fail_on_json(src, dst):
                calls.append(Path(dst))
                if Path(dst) == json_path:
                    raise OSError("simulated json replace failure")
                return real_replace(src, dst)

            new_manifest = {"version": 1, "table_sha256": hashlib.sha256(b"new-bin").hexdigest()}
            with mock.patch("os.replace", side_effect=fail_on_json):
                with self.assertRaisesRegex(OSError, "simulated json replace failure"):
                    exporter["save"](avatar, new_manifest, b"new-bin")
            self.assertEqual(bin_path.read_bytes(), b"old-bin")
            self.assertEqual(json_path.read_bytes(), old_json)
            self.assertEqual(list(Path(folder).glob("*.tmp")), [])

            # Fresh save (no prior bin) removes the newly replaced bin if json replace fails.
            fresh_avatar = Path(folder) / "fresh.vrm"
            fresh_bin = fresh_avatar.with_suffix(".secondary.bin")
            fresh_json = fresh_avatar.with_suffix(".secondary.json")

            def fail_on_fresh_json(src, dst):
                if Path(dst) == fresh_json:
                    raise OSError("simulated fresh failure")
                return real_replace(src, dst)

            with mock.patch("os.replace", side_effect=fail_on_fresh_json):
                with self.assertRaisesRegex(OSError, "simulated fresh failure"):
                    exporter["save"](fresh_avatar, new_manifest, b"new-bin")
            self.assertFalse(fresh_bin.exists())
            self.assertFalse(fresh_json.exists())
            self.assertEqual(list(Path(folder).glob("*.tmp")), [])

    def test_save_surfaces_bin_rollback_failure_when_json_replace_fails(self):
        import os as real_os
        with tempfile.TemporaryDirectory() as folder:
            avatar = Path(folder) / "avatar.vrm"
            bin_path = avatar.with_suffix(".secondary.bin")
            json_path = avatar.with_suffix(".secondary.json")
            exporter["save"](avatar, {"version": 1, "table_sha256": hashlib.sha256(b"old-bin").hexdigest()}, b"old-bin")
            old_json = json_path.read_bytes()

            real_replace = real_os.replace
            replace_count = 0

            def fail_json_and_rollback(src, dst):
                nonlocal replace_count
                replace_count += 1
                if Path(dst) == json_path:
                    raise OSError("simulated json replace failure")
                if Path(dst) == bin_path and replace_count > 1:
                    raise OSError("simulated bin rollback failure")
                return real_replace(src, dst)

            new_manifest = {"version": 1, "table_sha256": hashlib.sha256(b"new-bin").hexdigest()}
            with mock.patch("os.replace", side_effect=fail_json_and_rollback):
                with self.assertRaises(OSError) as ctx:
                    exporter["save"](avatar, new_manifest, b"new-bin")
            msg = str(ctx.exception)
            self.assertIn("simulated json replace failure", msg)
            self.assertIn("simulated bin rollback failure", msg)
            self.assertIn("mismatched", msg)
            self.assertIsInstance(ctx.exception.__cause__, OSError)
            self.assertIn("simulated json replace failure", str(ctx.exception.__cause__))
            # Sidecars are indeed mismatched, and no temp files are left behind.
            self.assertEqual(bin_path.read_bytes(), b"new-bin")
            self.assertEqual(json_path.read_bytes(), old_json)
            self.assertEqual(list(Path(folder).glob("*.tmp")), [])

            # Fresh save: json replace fails and unlinking the newly placed .secondary.bin also fails.
            fresh_avatar = Path(folder) / "fresh_fail.vrm"
            fresh_bin = fresh_avatar.with_suffix(".secondary.bin")
            fresh_json = fresh_avatar.with_suffix(".secondary.json")
            real_unlink = Path.unlink

            def fail_fresh_json(src, dst):
                if Path(dst) == fresh_json:
                    raise OSError("simulated fresh json failure")
                return real_replace(src, dst)

            def fail_fresh_bin_unlink(self_p, *args, **kwargs):
                if self_p == fresh_bin:
                    raise OSError("simulated fresh bin unlink failure")
                return real_unlink(self_p, *args, **kwargs)

            with mock.patch("os.replace", side_effect=fail_fresh_json), \
                    mock.patch.object(Path, "unlink", autospec=True, side_effect=fail_fresh_bin_unlink):
                with self.assertRaises(OSError) as fresh_ctx:
                    exporter["save"](fresh_avatar, new_manifest, b"new-bin")
            fresh_msg = str(fresh_ctx.exception)
            self.assertIn("simulated fresh json failure", fresh_msg)
            self.assertIn("simulated fresh bin unlink failure", fresh_msg)
            self.assertIn("mismatched", fresh_msg)
            self.assertIsInstance(fresh_ctx.exception.__cause__, OSError)
            self.assertTrue(fresh_bin.exists())
            self.assertFalse(fresh_json.exists())
            self.assertEqual(list(Path(folder).glob("*.tmp")), [])


if __name__ == "__main__":
    unittest.main()
