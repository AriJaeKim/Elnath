"""Check the traveler's elbow weights, bind pose and bent sleeve without Pillow."""
import builtins
from collections import defaultdict
from hashlib import sha256
import importlib.util
from math import atan2, cos, degrees, dist, hypot, pi, radians, sin
import os
from pathlib import Path
from shutil import copyfile
import json
import struct
import sys
from tempfile import TemporaryDirectory
import types
import unittest
from unittest import mock

_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)
    try:
        import patch_vrm_metadata as pvm
        import validate_props as vp
    finally:
        sys.path.remove(_TOOLS_DIR)
else:
    import patch_vrm_metadata as pvm
    import validate_props as vp

TOOLS = Path(__file__).resolve().parent
AVATARS = TOOLS.parent / "assets/avatars"
RIGS = "traveler.vrm", "traveler-layered.vrm"
INDEX_COMPONENT_FORMATS = {
    5121: "<B",
    5123: "<H",
    5125: "<I",
}

ELBOW_START_M = .376
ELBOW_M = .426
ELBOW_END_M = .476
ARM_HEIGHT_M = 1.26
MAX_RING_GAP_M = .010
COLUMNS = 16
DEPTH_RATIO = .97
WEIGHT_TOLERANCE = 1e-5
BIND_TOLERANCE_M = 1e-4
FLOAT32_SLACK = 1e-6

# Elbow bends of the saucer arm and the raised cup arm in the tea break, and
# the wedge that two rigid tubes leave open at each.
TEA_BENDS = {109: 60, 127: 78}
WEDGE_TOLERANCE = 1
# The worst sleeve edge reaches 2.27 times its length, on the outside at 127 degrees.
MAX_STRETCH = 2.5

# (distance from the midline, radius, depth offset) in metres, as authored
# before the elbow was blended.
UPPER_SLEEVE = ((.122, .032, 0), (.151, .078, 0), (.215, .085, 0), (.298, .071, 0),
                (.344, .079, -.006), (.376, .061, .004), (.409, .075, 0), (.446, .059, 0))
CUFF = ((.393, .058, 0), (.433, .071, 0), (.461, .064, 0), (.484, .072, 0),
        (.525, .049, 0), (.592, .039, 0), (.657, .033, 0))
BANDS = (((.235, .083, 0), (.259, .082, 0)), ((.261, .081, 0), (.273, .08, 0)),
         ((.486, .074, 0), (.509, .062, 0)), ((.589, .048, 0), (.645, .046, 0)),
         ((.604, .049, 0), (.615, .049, 0)))
PROFILES = {(p[0][0], p[-1][0]): p for p in (UPPER_SLEEVE, CUFF, *BANDS)}

# Recorded from the rigs and clip before the elbow was blended.
IDLE_SHA256 = "bc9691792df2e71f5259c39d9bab76460a5b332bc13126f137bf0ae81e4c54af"
SKELETON_SHA256 = "40e6e0c90e131ba2145ec77a4b5cb2d08c505a61ce9bdc778d53f990d23a36e1"
OTHER_GEOMETRY_SHA256 = {
    "traveler.vrm": "e4b155936998b9a9e34d10062d601b2840d45dfb6d032188bb35cba624b8f909",
    "traveler-layered.vrm": "5c6a046bc8a9b90903f88d074543636da2df69a5f3e0099e19055ed07351f8fa",
}


def smoothstep(along):
    t = min(1, max(0, (along-ELBOW_START_M)/(ELBOW_END_M-ELBOW_START_M)))
    return t*t*(3-2*t)


class Rig:
    """One VRM, with its sleeve vertices grouped into connected tubes."""

    def __init__(self, path):
        raw = path.read_bytes() if isinstance(path, Path) else bytes(path)
        doc, binary = vp.split_glb(raw)
        if binary is None:
            raise vp.Broken("GLB has no BIN chunk")
        self.doc, self.binary = doc, binary
        self.skin = self.doc["skins"][0]
        self.names = [self.doc["nodes"][j]["name"] for j in self.skin["joints"]]
        self.forearms = {i for i, name in enumerate(self.names) if name.endswith("LowerArm")}
        arms = self.forearms | {i for i, name in enumerate(self.names) if name.endswith("UpperArm")}
        self.vertices, self.tubes = [], []
        other = sha256()
        for part in self.doc["meshes"][0]["primitives"]:
            attrs = part["attributes"]
            rows = list(zip(self.read(attrs["POSITION"], "<3f"), self.read(attrs["NORMAL"], "<3f"),
                            self.read(attrs["TEXCOORD_0"], "<2f"), self.read(attrs["JOINTS_0"], "<4H"),
                            self.read(attrs["WEIGHTS_0"], "<4f"), strict=True))
            self.vertices.extend(rows)
            sleeve = {i for i, row in enumerate(rows) if row[3][0] in arms}
            other.update(self.doc["materials"][part["material"]]["name"].encode())
            for i, row in enumerate(rows):
                if i not in sleeve:
                    other.update(struct.pack("<8f4H4f", *(v for column in row for v in column)))
            corners = self.read_indices(part["indices"])
            self.collect(rows, sleeve, [corners[i:i+3] for i in range(0, len(corners), 3)])
        self.other_geometry = other.hexdigest()

    def read(self, index, fmt):
        accessor = self.doc["accessors"][index]
        view = self.doc["bufferViews"][accessor["bufferView"]]
        view_offset = view.get("byteOffset", 0)
        acc_offset = accessor.get("byteOffset", 0)
        count = accessor["count"]
        byte_len = count * struct.calcsize(fmt)
        view_len = view["byteLength"]
        if (type(view_offset) is not int or type(acc_offset) is not int
                or type(count) is not int or type(view_len) is not int
                or view_offset < 0 or acc_offset < 0 or count < 0
                or acc_offset + byte_len > view_len
                or view_offset + view_len > len(self.binary)):
            raise vp.Broken("accessor or bufferView exceeds BIN bounds")
        start = view_offset + acc_offset
        return struct.iter_unpack(fmt, self.binary[start:start+byte_len])

    def read_indices(self, index):
        accessor = self.doc["accessors"][index]
        component_type = accessor.get("componentType")
        fmt = INDEX_COMPONENT_FORMATS.get(component_type)
        if fmt is None:
            raise vp.Broken(f"unsupported index componentType: {component_type!r}")
        if accessor.get("type") != "SCALAR":
            raise vp.Broken("index accessor must be SCALAR")
        corners = [i for i, in self.read(index, fmt)]
        if len(corners) % 3 != 0:
            raise vp.Broken("triangle index count is not a multiple of 3")
        return corners

    def collect(self, rows, sleeve, faces):
        root = {i: i for i in sleeve}

        def find(i):
            while root[i] != i:
                root[i] = root[root[i]]
                i = root[i]
            return i

        faces = [f for f in faces if f[0] in sleeve]
        for a, b, c in faces:
            root[find(a)] = root[find(b)] = find(c)
        members, edges = defaultdict(list), defaultdict(set)
        for i in sorted(sleeve):
            members[find(i)].append(i)
        for face in faces:
            for a, b in zip(face, face[1:]+face[:1]):
                edges[find(a)].add((min(a, b), max(a, b)))
        for key, ids in members.items():
            self.tubes.append(Tube([rows[i] for i in ids],
                                   [(a-ids[0], b-ids[0]) for a, b in edges[key]], self.forearms))

    def skeleton(self):
        """Nodes, humanoid roles and inverse binds. The mesh is not part of it."""
        bones = [self.doc["nodes"][j] for j in self.skin["joints"]]
        roles = self.doc["extensions"]["VRMC_vrm"]["humanoid"]
        binds = list(self.read(self.skin["inverseBindMatrices"], "<16f"))
        text = json.dumps([bones, self.skin["joints"], roles, binds], sort_keys=True)
        return sha256(text.encode()).hexdigest()


class Tube:
    def __init__(self, rows, edges, forearms):
        self.points, self.normals, self.uvs, self.joints, self.weights = map(list, zip(*rows))
        # How far each point follows the lower arm, 0 to 1.
        self.shares = [sum(w for j, w in zip(joints, weights) if j in forearms)
                       for joints, weights in zip(self.joints, self.weights)]
        self.edges = edges
        step = COLUMNS+1
        self.rings = [range(i, i+step) for i in range(0, len(rows), step)]
        self.along = [abs(self.points[ring[0]][0]) for ring in self.rings]
        self.side = 1 if self.points[0][0] > 0 else -1
        self.profile = next(p for (a, b), p in PROFILES.items()
                            if abs(a-self.along[0]) < 1e-5 and abs(b-self.along[-1]) < 1e-5)
        # Before blending, a tube that began above the elbow stayed on the upper arm.
        self.rigid = 0. if self.along[0] < ELBOW_START_M else 1.

    def bent(self, angle, outer, rigid=False):
        """Skin every point with the forearm turned away from column `outer`.

        Return each point as (along, outward, across) from the elbow pivot.
        """
        y, z = -self.side*sin(2*pi*outer/COLUMNS-pi), cos(2*pi*outer/COLUMNS-pi)
        c, s = cos(radians(angle)), sin(radians(angle))
        out = []
        for point, share in zip(self.points, self.shares):
            share = self.rigid if rigid else share
            a, dy, dz = abs(point[0])-ELBOW_M, point[1]-ARM_HEIGHT_M, point[2]
            e, f = dy*y + dz*z, dy*z - dz*y
            out.append((a*(1-share) + share*(a*c + e*s), e*(1-share) + share*(e*c - a*s), f))
        return out


def open_wedge(tubes, angle, outer, rigid=False):
    """Degrees of the outer bend where a ray from the pivot meets no sleeve surface."""
    spans = []
    for tube in tubes:
        bent = tube.bent(angle, outer, rigid)
        line = [bent[ring[outer]] for ring in tube.rings]
        turns = [degrees(atan2(along, out)) for along, out, _ in line]
        for a, b in zip(turns, turns[1:]):
            if abs(a-b) < 180:
                spans.append((min(a, b), max(a, b)))
    gap, reached = 0., 0.
    for a, b in sorted(spans):
        if a > reached:
            gap += min(a, angle)-reached
        reached = max(reached, min(b, angle))
        if reached >= angle:
            break
    return gap + max(0, angle-reached)


class TravelerWeights(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.rigs = {name: Rig(AVATARS / name) for name in RIGS}

    def sleeves(self, rig, side):
        """The two nested tubes that meet at one elbow."""
        found = [t for t in rig.tubes if t.side == side and t.profile in (UPPER_SLEEVE, CUFF)]
        self.assertEqual([t.profile for t in sorted(found, key=lambda t: t.along[0])], [UPPER_SLEEVE, CUFF])
        return sorted(found, key=lambda t: t.along[0])

    def test_weights_are_valid(self):
        for name, rig in self.rigs.items():
            with self.subTest(rig=name):
                blended = 0
                for point, _, _, joints, weights in rig.vertices:
                    self.assertAlmostEqual(sum(weights), 1, delta=WEIGHT_TOLERANCE)
                    self.assertTrue(all(0 <= w <= 1 for w in weights), weights)
                    self.assertTrue(all(j < len(rig.names) for j in joints), joints)
                    self.assertTrue(all(j == 0 for j, w in zip(joints, weights) if w == 0), joints)
                    used = [rig.names[j] for j, w in zip(joints, weights) if w]
                    if len(used) > 1:
                        side = "left" if point[0] > 0 else "right"
                        self.assertEqual(used, [side+"UpperArm", side+"LowerArm"])
                        self.assertTrue(ELBOW_START_M < abs(point[0]) < ELBOW_END_M, point)
                        blended += 1
                self.assertGreater(blended, 0)

    def test_elbow_weight_rises_once_through_the_pivot(self):
        for name, rig in self.rigs.items():
            with self.subTest(rig=name):
                # Two sleeves and five bands on each arm.
                self.assertEqual(len(rig.tubes), 14)
                for side in (1, -1):
                    shares = sorted((abs(p[0]), share) for t in rig.tubes if t.side == side
                                    for p, share in zip(t.points, t.shares))
                    last = 0
                    for along, share in shares:
                        self.assertAlmostEqual(share, smoothstep(along), delta=WEIGHT_TOLERANCE)
                        self.assertGreaterEqual(share, last-WEIGHT_TOLERANCE)
                        last = share
                    for at, expected in ((ELBOW_START_M, 0), (ELBOW_M, .5), (ELBOW_END_M, 1)):
                        ring = [s for a, s in shares if abs(a-at) < FLOAT32_SLACK]
                        self.assertGreaterEqual(len(ring), COLUMNS+1, at)
                        for share in ring:
                            self.assertAlmostEqual(share, expected, delta=WEIGHT_TOLERANCE)

    def test_nested_tubes_share_rings_and_weights(self):
        for name, rig in self.rigs.items():
            with self.subTest(rig=name):
                for side in (1, -1):
                    upper, cuff = self.sleeves(rig, side)
                    for tube in (upper, cuff):
                        for a, b in zip(tube.along, tube.along[1:]):
                            if b > ELBOW_START_M+FLOAT32_SLACK and a < ELBOW_END_M-FLOAT32_SLACK:
                                self.assertLessEqual(b-a, MAX_RING_GAP_M+FLOAT32_SLACK)
                    shared = [(a, b) for a, x in zip(upper.rings, upper.along)
                              for b, y in zip(cuff.rings, cuff.along) if abs(x-y) < FLOAT32_SLACK]
                    self.assertEqual(len(shared), 6)
                    for ring_a, ring_b in shared:
                        for i, j in zip(ring_a, ring_b):
                            self.assertEqual(upper.joints[i], cuff.joints[j])
                            for a, b in zip(upper.weights[i], cuff.weights[j]):
                                self.assertAlmostEqual(a, b, delta=WEIGHT_TOLERANCE)

    def test_bind_pose_keeps_the_authored_sleeve(self):
        for name, rig in self.rigs.items():
            with self.subTest(rig=name):
                for tube in rig.tubes:
                    profile = tube.profile
                    for along, _, _ in profile:
                        self.assertLess(min(abs(along-x) for x in tube.along), FLOAT32_SLACK)
                    for ring, along in zip(tube.rings, tube.along):
                        (a, r0, z0), (b, r1, z1) = next(
                            (p, q) for p, q in zip(profile, profile[1:]) if along <= q[0]+FLOAT32_SLACK)
                        t = (along-a)/(b-a)
                        radius, depth = r0+(r1-r0)*t, z0+(z1-z0)*t
                        for j, i in enumerate(ring):
                            angle = 2*pi*j/COLUMNS-pi
                            expected = (tube.side*along, ARM_HEIGHT_M-tube.side*radius*sin(angle),
                                        depth+radius*DEPTH_RATIO*cos(angle))
                            self.assertLessEqual(dist(tube.points[i], expected), BIND_TOLERANCE_M)
                            self.assertAlmostEqual(hypot(*tube.normals[i]), 1, places=5)
                            u, v = tube.uvs[i]
                            self.assertAlmostEqual(u, j/COLUMNS, places=5)
                            self.assertAlmostEqual(
                                v, 1-(along-profile[0][0])/(profile[-1][0]-profile[0][0]), places=5)

    def test_skeleton_clip_and_other_geometry_are_unchanged(self):
        self.assertEqual(sha256((AVATARS / "traveler.vrma").read_bytes()).hexdigest(), IDLE_SHA256)
        for name, rig in self.rigs.items():
            with self.subTest(rig=name):
                self.assertEqual(rig.skeleton(), SKELETON_SHA256)
                self.assertEqual(rig.other_geometry, OTHER_GEOMETRY_SHA256[name])

    def test_vrm_metadata_includes_all_mit_sfw_permission_flags(self):
        safety_flags = (
            "allowExcessivelyViolentUsage",
            "allowExcessivelySexualUsage",
            "allowPoliticalOrReligiousUsage",
            "allowAntisocialOrHateUsage",
        )
        for name, rig in self.rigs.items():
            with self.subTest(rig=name):
                self.assertEqual(pvm.validate_vrm_metadata(rig.doc, require_mit=True), [])
                meta = rig.doc["extensions"]["VRMC_vrm"]["meta"]
                for flag in safety_flags:
                    self.assertIn(flag, meta)
                    self.assertIs(meta[flag], False)

    def test_tea_bends_leave_no_wedge(self):
        for name, rig in self.rigs.items():
            with self.subTest(rig=name):
                for side in (1, -1):
                    pair = self.sleeves(rig, side)
                    for angle, wedge in TEA_BENDS.items():
                        for outer in range(COLUMNS):
                            with self.subTest(side=side, angle=angle, outer=outer):
                                # Rigid tubes on the same geometry reproduce the original fault.
                                self.assertAlmostEqual(open_wedge(pair, angle, outer, rigid=True), wedge,
                                                       delta=WEDGE_TOLERANCE)
                                self.assertEqual(open_wedge(pair, angle, outer), 0)

    def test_bent_layers_stay_together_and_stretch_is_bounded(self):
        for name, rig in self.rigs.items():
            with self.subTest(rig=name):
                for side in (1, -1):
                    upper, cuff = self.sleeves(rig, side)
                    for angle in TEA_BENDS:
                        for outer in range(COLUMNS):
                            a, b = upper.bent(angle, outer), cuff.bent(angle, outer)
                            for ring, x in zip(upper.rings, upper.along):
                                for other, y in zip(cuff.rings, cuff.along):
                                    if abs(x-y) < FLOAT32_SLACK:
                                        for i, j in zip(ring, other):
                                            bind = dist(upper.points[i], cuff.points[j])
                                            self.assertLessEqual(dist(a[i], b[j]), bind+FLOAT32_SLACK)
                            for tube, points in ((upper, a), (cuff, b)):
                                for i, j in tube.edges:
                                    bind = dist(tube.points[i], tube.points[j])
                                    self.assertLessEqual(dist(points[i], points[j]), MAX_STRETCH*bind)


def _pack_glb(doc, binary=None):
    header = json.dumps(doc, separators=(",", ":")).encode("utf-8")
    header += b" " * (-len(header) % 4)
    chunks = struct.pack("<II", len(header), vp.JSON_CHUNK) + header
    if binary is not None:
        padded = bytes(binary) + b"\0" * (-len(binary) % 4)
        chunks += struct.pack("<II", len(padded), vp.BIN_CHUNK) + padded
    return struct.pack("<4sII", b"glTF", 2, 12 + len(chunks)) + chunks


def _minimal_rig_glb(*, omit_first_offset=False, index_component_type=5123, pad_index_view=0):
    """Construct a minimal valid VRM GLB with one non-sleeve triangle for Rig container checks."""
    data = bytearray()
    views = []
    accessors = []

    def add_accessor(raw_bytes, component_type, count, kind, *, omit_offset=False, extra_pad=0):
        data.extend(b"\0" * (-len(data) % 4))
        start = len(data)
        data.extend(raw_bytes)
        if extra_pad:
            data.extend(b"\0" * extra_pad)
        view = {"buffer": 0, "byteLength": len(data) - start}
        if not (omit_offset and start == 0):
            view["byteOffset"] = start
        views.append(view)
        accessors.append({
            "bufferView": len(views) - 1,
            "componentType": component_type,
            "count": count,
            "type": kind,
        })
        return len(accessors) - 1

    pos = add_accessor(
        struct.pack("<9f", 0.0, 0.0, 0.0, 0.1, 0.0, 0.0, 0.0, 0.1, 0.0),
        5126, 3, "VEC3", omit_offset=omit_first_offset,
    )
    nrm = add_accessor(struct.pack("<9f", 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0), 5126, 3, "VEC3")
    uvs = add_accessor(struct.pack("<6f", 0.0, 0.0, 1.0, 0.0, 0.0, 1.0), 5126, 3, "VEC2")
    jnt = add_accessor(struct.pack("<12H", 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0), 5123, 3, "VEC4")
    wgt = add_accessor(
        struct.pack("<12f", 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0),
        5126, 3, "VEC4",
    )
    ibm = add_accessor(
        struct.pack("<16f", 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1),
        5126, 1, "MAT4",
    )
    idx_code = {5121: "<3B", 5123: "<3H", 5125: "<3I"}.get(index_component_type, "<3f")
    idx_raw = struct.pack(idx_code, 0, 1, 2)
    idx = add_accessor(idx_raw, index_component_type, 3, "SCALAR", extra_pad=pad_index_view)

    doc = {
        "asset": {"version": "2.0"},
        "nodes": [{"name": "hips"}, {"name": "mesh", "mesh": 0, "skin": 0}],
        "skins": [{"joints": [0], "inverseBindMatrices": ibm}],
        "materials": [{"name": "ink"}],
        "meshes": [{
            "primitives": [{
                "attributes": {
                    "POSITION": pos,
                    "NORMAL": nrm,
                    "TEXCOORD_0": uvs,
                    "JOINTS_0": jnt,
                    "WEIGHTS_0": wgt,
                },
                "material": 0,
                "indices": idx,
            }],
        }],
        "accessors": accessors,
        "bufferViews": views,
        "buffers": [{"byteLength": len(data)}],
        "extensionsUsed": ["VRMC_vrm"],
        "extensions": {
            "VRMC_vrm": {
                "specVersion": "1.0",
                "humanoid": {"humanBones": {"hips": {"node": 0}}},
            },
        },
    }
    return _pack_glb(doc, data)


class ContainerAndAccessorChecks(unittest.TestCase):
    def test_split_glb_rejects_corrupt_containers_and_missing_bin(self):
        with self.assertRaises(vp.Broken):
            Rig(b"not-a-glb")
        json_only = _pack_glb({"asset": {"version": "2.0"}}, binary=None)
        with self.assertRaises(vp.Broken):
            Rig(json_only)
        valid = bytearray(_minimal_rig_glb())
        struct.pack_into("<I", valid, 8, len(valid) + 4)
        with self.assertRaises(vp.Broken):
            Rig(bytes(valid))

    def test_omitted_buffer_view_byte_offset_defaults_to_zero(self):
        glb = _minimal_rig_glb(omit_first_offset=True)
        doc, _ = vp.split_glb(glb)
        self.assertNotIn("byteOffset", doc["bufferViews"][0])
        rig = Rig(glb)
        self.assertEqual(len(rig.vertices), 3)

    def test_index_component_types_5121_5123_5125_and_reject_invalid(self):
        expected_digest = Rig(_minimal_rig_glb(index_component_type=5123)).other_geometry
        for component_type, pad in ((5121, 1), (5123, 2), (5125, 0)):
            with self.subTest(componentType=component_type):
                rig = Rig(_minimal_rig_glb(index_component_type=component_type, pad_index_view=pad))
                self.assertEqual(len(rig.vertices), 3)
                self.assertEqual(rig.other_geometry, expected_digest)
        with self.assertRaises(vp.Broken):
            Rig(_minimal_rig_glb(index_component_type=5126))


class GeneratorImportSafety(unittest.TestCase):
    def _load_module_with_zero_writes(self, module_name, script_path):
        real_open = builtins.open
        real_path_open = Path.open

        def guarded_open(file, mode="r", *args, **kwargs):
            if any(flag in mode for flag in ("w", "a", "x", "+")):
                raise AssertionError(f"unexpected file write open({file!r}, {mode!r}) on import")
            return real_open(file, mode, *args, **kwargs)

        def guarded_path_open(path_self, mode="r", *args, **kwargs):
            if any(flag in mode for flag in ("w", "a", "x", "+")):
                raise AssertionError(f"unexpected Path.open({path_self!r}, {mode!r}) on import")
            return real_path_open(path_self, mode, *args, **kwargs)

        with (
            mock.patch.object(builtins, "open", side_effect=guarded_open),
            mock.patch.object(Path, "open", autospec=True, side_effect=guarded_path_open),
            mock.patch.object(Path, "mkdir", side_effect=AssertionError("unexpected Path.mkdir on import")),
            mock.patch.object(Path, "write_bytes", side_effect=AssertionError("unexpected Path.write_bytes on import")),
            mock.patch.object(Path, "write_text", side_effect=AssertionError("unexpected Path.write_text on import")),
            mock.patch.object(Path, "replace", side_effect=AssertionError("unexpected Path.replace on import")),
            mock.patch.object(os, "makedirs", side_effect=AssertionError("unexpected os.makedirs on import")),
            mock.patch.object(os, "mkdir", side_effect=AssertionError("unexpected os.mkdir on import")),
            mock.patch.object(os, "replace", side_effect=AssertionError("unexpected os.replace on import")),
        ):
            spec = importlib.util.spec_from_file_location(module_name, script_path)
            module = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(module)
            return module

    def test_importing_generators_produces_zero_disk_writes(self):
        # Verify both in pure stdlib (PIL absent) and when a PIL package is present.
        with mock.patch.dict(sys.modules, {"PIL": None, "PIL.Image": None, "PIL.ImageDraw": None}):
            traveler_mod = self._load_module_with_zero_writes(
                "_test_import_generate_traveler", TOOLS / "generate_traveler.py")
            hud_mod = self._load_module_with_zero_writes(
                "_test_import_generate_hud_no_pil", TOOLS / "generate_hud.py")
        self.assertTrue(callable(traveler_mod.main))
        self.assertTrue(callable(hud_mod.main))

        fake_pil = types.ModuleType("PIL")
        fake_image = types.ModuleType("PIL.Image")
        fake_draw = types.ModuleType("PIL.ImageDraw")
        fake_image.new = mock.Mock(side_effect=AssertionError("Image.new called during import"))
        fake_draw.Draw = mock.Mock(side_effect=AssertionError("ImageDraw.Draw called during import"))
        fake_pil.Image = fake_image
        fake_pil.ImageDraw = fake_draw
        with mock.patch.dict(
            sys.modules,
            {"PIL": fake_pil, "PIL.Image": fake_image, "PIL.ImageDraw": fake_draw},
        ):
            hud_with_pil = self._load_module_with_zero_writes(
                "_test_import_generate_hud_with_pil", TOOLS / "generate_hud.py")
        self.assertTrue(callable(hud_with_pil.main))

    def test_explicit_main_writes_only_to_requested_output_folder(self):
        spec = importlib.util.spec_from_file_location(
            "_test_run_generate_traveler", TOOLS / "generate_traveler.py")
        traveler_mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(traveler_mod)

        with TemporaryDirectory() as folder:
            root = Path(folder)
            textures = root / "textures"
            textures.mkdir()
            src_textures = TOOLS.parent / "assets/textures"
            for name in ("face", "shift", "iris", "hair", "gloss", "coat", "ring", "cloth"):
                copyfile(src_textures / f"{name}.png", textures / f"{name}.png")
            avatars = root / "avatars"
            self.assertFalse(avatars.exists())
            traveler_mod.main(out=avatars)
            for name in ("traveler.vrm", "traveler-layered.vrm", "traveler.vrma"):
                self.assertEqual(
                    sha256((avatars / name).read_bytes()).hexdigest(),
                    sha256((AVATARS / name).read_bytes()).hexdigest(),
                    name,
                )


if __name__ == "__main__":
    unittest.main()
