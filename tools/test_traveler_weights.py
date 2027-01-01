"""Check the traveler's elbow weights, bind pose and bent sleeve without Pillow."""
from collections import defaultdict
from hashlib import sha256
from math import atan2, cos, degrees, dist, hypot, pi, radians, sin
from pathlib import Path
import json
import struct
import unittest

AVATARS = Path(__file__).resolve().parents[1] / "assets/avatars"
RIGS = "traveler.vrm", "traveler-layered.vrm"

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
        raw = path.read_bytes()
        size, = struct.unpack_from("<I", raw, 12)
        self.doc, self.binary = json.loads(raw[20:20+size]), raw[28+size:]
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
            corners = [i for i, in self.read(part["indices"], "<H")]
            self.collect(rows, sleeve, [corners[i:i+3] for i in range(0, len(corners), 3)])
        self.other_geometry = other.hexdigest()

    def read(self, index, fmt):
        accessor = self.doc["accessors"][index]
        view = self.doc["bufferViews"][accessor["bufferView"]]
        start = view["byteOffset"]
        return struct.iter_unpack(fmt, self.binary[start:start+view["byteLength"]])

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


if __name__ == "__main__":
    unittest.main()
