//! Shared, vertex-painted meshes for grounded scatter and flowering street trees.
use super::{
    Valley,
    paint::Paint,
    sway::{Hold, Sway},
};
use bevy::{asset::RenderAssetUsages, mesh::PrimitiveTopology, prelude::*};
use elnath_core::{Biome, PositionMm, Region};
use std::{
    f32::consts::{FRAC_PI_4, TAU},
    ops::Range,
};

#[derive(Default)]
pub(crate) struct Brush {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    colors: Vec<[f32; 4]>,
}

impl Brush {
    pub(crate) fn triangle(&mut self, points: [Vec3; 3], rgb: u32) {
        self.painted(points, rgb, 1.);
    }

    /// As [`triangle`](Self::triangle), with vertex alpha 0. masonry.wesl
    /// shades that as bare iron on any stone finish. Nothing reads it as
    /// transparency: every stone material is opaque.
    pub(crate) fn iron_triangle(&mut self, points: [Vec3; 3], rgb: u32) {
        self.painted(points, rgb, 0.);
    }

    fn painted(&mut self, points: [Vec3; 3], rgb: u32, alpha: f32) {
        let [_, r, g, b] = rgb.to_be_bytes();
        self.face(points);
        let tint = Color::srgb_u8(r, g, b).to_linear().with_alpha(alpha);
        self.colors.extend([tint.to_f32_array(); 3]);
    }

    fn face(&mut self, [a, b, c]: [Vec3; 3]) {
        self.positions.extend([a, b, c].map(|p| p.to_array()));
        let normal = (b - a).cross(c - a).normalize();
        self.normals.extend([normal.to_array(); 3]);
    }

    fn surface(&mut self, points: [Vec3; 3], depths: [f32; 3]) {
        self.face(points);
        self.colors.extend(depths.map(|depth| [depth, 0., 0., 1.]));
    }

    pub(crate) fn finish(self) -> Mesh {
        Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, self.positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, self.normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, self.colors)
    }

    // Tapered branch or petal. The end rings are perpendicular to the stem.
    fn tier(&mut self, a: Vec3, b: Vec3, lo: f32, hi: f32, rgb: u32) {
        self.fluted_tier(a, b, [lo; 2], hi, rgb);
    }

    // As `tier`, with the lower ring's even and odd points at their own radii.
    fn fluted_tier(&mut self, a: Vec3, b: Vec3, lo: [f32; 2], hi: f32, rgb: u32) {
        let axis = Quat::from_rotation_arc(Vec3::Y, (b - a).normalize());
        let rim = |i: usize| axis * fluted(i);
        for i in 0..14 {
            let (u, v) = (rim(i), rim(i + 1));
            let (below_u, below_v) = (a + u * lo[i % 2], a + v * lo[(i + 1) % 2]);
            self.triangle([below_u, below_v, b + u * hi], rgb);
            if hi > 0. {
                self.triangle([below_v, b + v * hi, b + u * hi], rgb);
            }
        }
    }

    // Closes the lower ring of an upright tier.
    fn base(&mut self, centre: Vec3, radius: f32, rgb: u32) {
        for i in 0..14 {
            let [u, v] = [i, i + 1].map(|k| centre + fluted(k) * radius);
            self.triangle([centre, v, u], rgb);
        }
    }

    // Five open petals on the end of a grass blade, with a gap between each.
    fn flower(&mut self, tip: Vec3) {
        for j in 0..5 {
            let t = j as f32 * TAU / 5.;
            let corner = |t: f32| tip + Vec3::new(t.cos(), 0.45, t.sin()) * PETAL_M;
            self.triangle(
                // Wound to face up, or the sun never lights the petal.
                [tip, corner(t + PETAL_HALF_RAD), corner(t - PETAL_HALF_RAD)],
                FLOWER,
            );
        }
    }

    // Where a ray from the axis of a tube lying along X, at `turn` radians from
    // +Y towards +Z, leaves its facets: the point and that facet's normal.
    fn flank(&self, x: f32, turn: f32) -> (Vec3, Vec3) {
        let out = Vec3::new(0., turn.cos(), turn.sin());
        let all = 0..self.positions.len() / 3;
        self.cast(all, Vec3::X * x, out)
            .expect("the ray meets a facet")
    }

    // The nearest point where a ray meets one of the triangles in `range`, and
    // that triangle's normal.
    fn cast(&self, range: Range<usize>, origin: Vec3, out: Vec3) -> Option<(Vec3, Vec3)> {
        let (facets, _) = self.positions.as_chunks::<3>();
        facets[range.clone()]
            .iter()
            .zip(self.normals[range.start * 3..].iter().step_by(3))
            .filter_map(|(facet, &normal)| {
                let [a, b, c] = facet.map(Vec3::from_array);
                let normal = Vec3::from_array(normal);
                let along = (a - origin).dot(normal) / out.dot(normal);
                let hit = origin + out * along;
                let inside = [(a, b), (b, c), (c, a)]
                    .iter()
                    .all(|&(u, v)| (v - u).cross(hit - u).dot(normal) >= -1e-7);
                (along > 0. && inside).then_some((along, hit, normal))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, hit, normal)| (hit, normal))
    }

    // A triangle wound to face away from `inside`.
    fn facing_out(&mut self, [a, b, c]: [Vec3; 3], inside: Vec3, rgb: u32) {
        let outward = (b - a).cross(c - a).dot((a + b + c) / 3. - inside) > 0.;
        self.triangle(if outward { [a, b, c] } else { [a, c, b] }, rgb);
    }

    // A closed four-sided sliver, for a twig or a folded leaf.
    fn sliver(&mut self, [a, b, c, d]: [Vec3; 4], rgb: u32) {
        let inside = (a + b + c + d) / 4.;
        for face in [[a, b, c], [a, b, d], [a, c, d], [b, c, d]] {
            self.facing_out(face, inside, rgb);
        }
    }

    // A squirrel's drey in the fork of a blossom tree's lowest bough: a dark
    // oval of woven leaves and twigs with three pale folded leaf ends. It reads
    // the upper trunk and that bough from the brush, so it must follow them.
    /// The blades and flowers of `tuft`.
    fn tuft_blades(&mut self, palette: [u32; 3]) {
        for i in 0..64 {
            let [foot, knee, tip] = blade(i);
            let edge = blade_edge(i);
            let (a, b) = (knee - edge * 0.61, knee + edge * 0.61);
            self.triangle([foot - edge, foot + edge, a], palette[i % 3]);
            self.triangle([a, foot + edge, b], palette[i % 3]);
            self.triangle([a, b, tip], palette[2]);
            if i % 7 == 0 {
                self.flower(tip);
            }
        }
    }

    /// One froth lobe: a closed, squat five-sided bipyramid of ten triangles.
    fn lobe(&mut self, centre: Vec3, radius: f32, rgb: u32) {
        let rim = |i: usize| {
            let (sin, cos) = (TAU * i as f32 / 5.).sin_cos();
            centre + Vec3::new(cos, 0., sin) * radius
        };
        for apex in [1., -1.] {
            let apex = centre + Vec3::Y * (apex * FROTH_SQUASH * radius);
            for i in 0..5 {
                self.facing_out([rim(i), rim(i + 1), apex], centre, rgb);
            }
        }
    }

    fn drey(&mut self) {
        const LEAVES: [u32; 3] = [0x3a2a22, 0x4a3826, 0x33341f];
        const TWIGS: [u32; 2] = [0x241a16, 0x5a4332];
        // Half length, half height and half width.
        let half = Vec3::from_array(DREY_HALF_M);
        let mut centre = Vec3::new(0.5, 1.8, trunk(0.39).z);
        // Rest the end on the trunk and the belly on the bough. Each move
        // shifts the other contact a little, so settle over a few rounds.
        for _ in 0..4 {
            let (wood, _) = self
                .cast(DREY_TRUNK, centre, Vec3::NEG_X)
                .expect("the trunk is behind the drey");
            centre.x = wood.x + half.x - DREY_EMBED_M;
            let (wood, _) = self
                .cast(DREY_BOUGH, centre, Vec3::NEG_Y)
                .expect("the bough is under the drey");
            centre.y = wood.y + half.y - DREY_EMBED_M;
        }
        // A point at `lon` around and `lat` up the oval, `out` times its size.
        let at = |lon: f32, lat: f32, out: f32| {
            let unit = Vec3::new(lat.cos() * lon.cos(), lat.sin(), lat.cos() * lon.sin());
            centre + unit * half * out
        };
        let oval = self.positions.len() / 3;
        let lats = [-2, -1, 0, 1, 2].map(|k| k as f32 * FRAC_PI_4);
        for (band, pair) in lats.windows(2).enumerate() {
            for k in 0..8 {
                let [u, v] = [k, k + 1].map(|k| k as f32 * FRAC_PI_4);
                let rgb = LEAVES[(k + band) % 3];
                // The end bands close on a pole with one triangle each.
                if band > 0 {
                    let face = [at(u, pair[0], 1.), at(v, pair[0], 1.), at(u, pair[1], 1.)];
                    self.facing_out(face, centre, rgb);
                }
                if band < 3 {
                    let base = if band > 0 { v } else { u };
                    let face = [
                        at(base, pair[0], 1.),
                        at(v, pair[1], 1.),
                        at(u, pair[1], 1.),
                    ];
                    self.facing_out(face, centre, rgb);
                }
            }
        }
        // A point just under the oval's facets, which lie inside the smooth
        // oval that `at` follows.
        let oval = oval..self.positions.len() / 3;
        let rooted = |brush: &Self, lon: f32, lat: f32| {
            let out = (at(lon, lat, 1.) - centre).normalize();
            let (hit, _) = brush
                .cast(oval.clone(), centre, out)
                .expect("the oval surrounds its centre");
            hit - out * DREY_LEAF_ROOT_M
        };
        for k in 0..6 {
            let lon = k as f32 * TAU / 6.;
            let tilt = [0.5, -0.35][k % 2];
            let (a, b) = (at(lon, tilt, 1.08), at(lon + 1., -tilt * 0.6, 1.08));
            let middle = (a + b) / 2.;
            let lift = (middle - centre).normalize();
            let side = (b - a).cross(lift).normalize();
            self.sliver(
                [a, b, middle + lift * 0.022, middle + side * 0.012],
                TWIGS[k % 2],
            );
        }
        for [lon, lat] in [[1.2, 0.6], [-1.1, 0.35], [0.2, 1.]] {
            self.sliver(
                [
                    rooted(self, lon - 0.22, lat),
                    rooted(self, lon + 0.22, lat),
                    at(lon, lat + 0.05, 1.12),
                    at(lon, lat - 0.45, 1.12),
                ],
                DREY_LEAF_END,
            );
        }
    }

    // Three turkeytail brackets along the +Z flank of the fallen log, staggered
    // along it and around it. Each is a closed wedge: its two roots sit just
    // inside the wood and its thin lip reaches outwards.
    fn turkeytails(&mut self) {
        // Position along the log, turn around it and reach, per fan.
        const FANS: [[f32; 3]; 3] = [
            [-0.43, 0.82, 0.042],
            [-0.33, 1.22, 0.049],
            [-0.22, 0.9, 0.035],
        ];
        // Upper edge of each band as a share of the reach, and its colour.
        const BANDS: [(f32, u32); 3] = [(0.48, 0x55443c), (0.83, 0x7c695b), (1., 0xd8cbb0)];
        const UNDERSIDE: u32 = 0x2b211d;
        let roots = FANS.map(|[x, turn, reach]| {
            let [top, under] = [turn, turn + UNDER_ROOT_RAD].map(|turn| {
                let (at, normal) = self.flank(x, turn);
                at - normal * FUNGUS_EMBED_M
            });
            (top, under, reach)
        });
        for (root, under, reach) in roots {
            let rim: [Vec3; FAN_SEGMENTS + 1] = std::array::from_fn(|k| {
                let angle = FAN_HALF_RAD * (2. * k as f32 / FAN_SEGMENTS as f32 - 1.);
                let out = Vec3::new(angle.sin(), 0., angle.cos());
                // A wavy lip that droops a little.
                let wave = [1., 0.93][k % 2];
                root + out * reach * wave - Vec3::Y * FUNGUS_DROOP_M
            });
            for k in 0..FAN_SEGMENTS {
                let mut inner = [root; 2];
                for (band, &(share, rgb)) in BANDS.iter().enumerate() {
                    let outer = [rim[k], rim[k + 1]].map(|p| root.lerp(p, share));
                    if band == 0 {
                        self.triangle([root, outer[0], outer[1]], rgb);
                    } else {
                        self.triangle([inner[0], outer[0], outer[1]], rgb);
                        self.triangle([inner[0], outer[1], inner[1]], rgb);
                    }
                    inner = outer;
                }
                self.triangle([under, rim[k + 1], rim[k]], UNDERSIDE);
            }
            self.triangle([root, under, rim[0]], UNDERSIDE);
            self.triangle([root, rim[FAN_SEGMENTS], under], UNDERSIDE);
        }
    }

    // One leaf and its bloom, both closed. `lean` runs from foot to tip.
    fn sprig(&mut self, foot: Vec3, lean: Vec3, bloom: u32) {
        self.sized_sprig(foot, lean, bloom, BLOOM_M);
    }

    fn sized_sprig(&mut self, foot: Vec3, lean: Vec3, bloom: u32, radius: f32) {
        const LEAF: u32 = 0x398058;
        let tip = foot + lean;
        let (left, right) = (foot - Vec3::X * 0.09, foot + Vec3::X * 0.09);
        let back = foot - Vec3::Z * 0.02;
        for face in [
            [left, right, tip],
            [right, back, tip],
            [back, left, tip],
            [left, back, right],
        ] {
            self.triangle(face, LEAF);
        }
        let scale = radius / BLOOM_M;
        let cup = tip - Vec3::Y * 0.065 * scale;
        self.base(cup, 0.03 * scale, bloom);
        self.tier(cup, tip, 0.03 * scale, radius, bloom);
        self.tier(tip, tip + Vec3::Y * 0.076 * scale, radius, 0., bloom);
    }
}

// Unit ring of 14 points around +Y with alternate points drawn in.
fn fluted(i: usize) -> Vec3 {
    let theta = TAU * (i % 14) as f32 / 14.;
    Vec3::new(theta.sin(), 0., theta.cos()) * if i.is_multiple_of(2) { 1. } else { 0.81 }
}

/// Centre of a trunk at `t`, from 0 at the foot to 1 at the top.
fn trunk(t: f32) -> Vec3 {
    Vec3::new(0.26 * (t * 5.).sin(), t * 4.1 - 0.15, 0.18 * t * t)
}

const TRUNK_TIERS: usize = 8;
/// The trunk stands still up to this tier. Everything above it turns as one.
const JOINT_TIER: usize = 3;
const JOINT_T: f32 = JOINT_TIER as f32 / TRUNK_TIERS as f32;
/// Bark inside the lower trunk that covers the crease of a turned joint.
const SLEEVE_M: f32 = 0.1;
/// Widening of the buried foot ring: seven root ridges and the bark between.
const ROOT_FLARE: [f32; 2] = [1.75, 1.3];
/// How far the flared ring sits below the trunk's foot, along the trunk, as a
/// share of its first tier. This keeps the open ring under ground on a slope.
const ROOT_SINK: f32 = 0.6;

/// One tree rooted at the origin, in the parts that move separately.
pub(crate) struct Tree {
    trunk: Mesh,
    boughs: Mesh,
    crown: Mesh,
}

impl Tree {
    /// All the bark as one mesh, and the crown, for trees that stand still.
    pub(crate) fn still(mut self) -> (Mesh, Mesh) {
        let joined = self.trunk.merge(&self.boughs);
        joined.expect("both bark meshes have the same attributes");
        (self.trunk, self.crown)
    }
}

/// Half length, half height and half width of a drey's oval, in mesh metres.
const DREY_HALF_M: [f32; 3] = [0.155, 0.11, 0.125];
/// How far a drey's two supports sit inside the wood.
const DREY_EMBED_M: f32 = 0.001;
/// How far the base of each pale leaf end sits inside the oval.
const DREY_LEAF_ROOT_M: f32 = 0.004;
const DREY_LEAF_END: u32 = 0xd6c99a;
/// Triangles of one tapered tier, and where the bough mesh holds the upper
/// trunk (after the joint's sleeve) and the lower half of the first bough.
const TIER_TRIANGLES: usize = 28;
const DREY_TRUNK: Range<usize> = TIER_TRIANGLES..(1 + TRUNK_TIERS - JOINT_TIER) * TIER_TRIANGLES;
const DREY_BOUGH: Range<usize> = DREY_TRUNK.end..DREY_TRUNK.end + TIER_TRIANGLES;

pub(crate) fn tree(evergreen: bool) -> Tree {
    tree_with(evergreen, false)
}

/// As `tree`, with a drey woven into the boughs if `drey`.
fn tree_with(evergreen: bool, drey: bool) -> Tree {
    let mut lower = Brush::default();
    let mut brush = Brush::default();
    let bark = 0x67394a;
    let joint = trunk(JOINT_T);
    let down = (trunk(JOINT_T - 0.125) - joint).normalize() * SLEEVE_M;
    brush.tier(joint + down, joint, 0.185, 0.27 - JOINT_T * 0.19, bark);
    for i in 0..TRUNK_TIERS {
        let t = i as f32 / TRUNK_TIERS as f32;
        let part = if i < JOINT_TIER {
            &mut lower
        } else {
            &mut brush
        };
        let (mut a, b) = (trunk(t), trunk(t + 0.125));
        let (mut lo, hi) = ([0.27 - t * 0.19; 2], 0.25 - t * 0.19);
        if i == 0 {
            // Widening the sunk ring too would swell the impostor's bounds.
            lo = ROOT_FLARE.map(|k| lo[0] * k);
            a -= (b - a) * ROOT_SINK;
        }
        part.fluted_tier(a, b, lo, hi, bark);
    }

    let mut crown = Brush::default();
    let mut uvs = Vec::new();
    let palette: [u32; 3] = if evergreen {
        [0x2f5450, 0x4a7060, 0x83946a]
    } else {
        [0x96505f, 0xb67f86, 0xcdb4ab]
    };
    for i in 0..10 {
        let angle = i as f32 * 2.4;
        let along = Vec3::new(angle.cos(), 0., angle.sin());
        let t = i as f32 / 10.;
        let root = trunk(0.39 + t * 0.55);
        let reach = if evergreen { 1.3 } else { 1.68 };
        // Fir sprays shrink towards the top to draw a cone.
        let taper = if evergreen { 1. - 0.55 * t } else { 1. };
        let elbow = root + along * reach * (1. - t) * 0.72 + Vec3::Y * 0.41;
        let tip = root + along * reach * (1. - t) + Vec3::Y * (1.15 + t * 0.4);
        brush.tier(root, elbow, 0.13, 0.085, bark);
        brush.tier(elbow, tip, 0.09, 0.045, bark);
        for j in 0..6 {
            let a = j as f32 * 2.4 + angle;
            let spread = if j == 0 { 0. } else { 0.68 * taper };
            let offset = Vec3::new(a.sin(), 0., a.cos()) * spread;
            let lift = if j == 0 { 0.54 * taper } else { 0.21 * a.sin() };
            let center = tip + offset + Vec3::Y * lift;
            // Cross three sprays per bough. Tilt the cards for overhead views
            // and shade them as a crown rather than three flat planes.
            for k in 0..3 {
                let theta = a + k as f32 * TAU / 3.;
                let out = Vec3::new(theta.sin(), 0., theta.cos());
                let right = out.cross(Vec3::Y);
                let up = Vec3::Y + out * 0.54;
                let radius = (1.04 + 0.19 * theta.sin()) * taper;
                let [_, r, g, b] = palette[if j == 0 {
                    2
                } else if k == 0 {
                    0
                } else {
                    1
                }]
                .to_be_bytes();
                let tint = Color::srgb_u8(r, g, b).to_linear().to_f32_array();
                for [u, v] in [[0., 0.], [0., 1.], [1., 1.], [0., 0.], [1., 1.], [1., 0.]] {
                    let q = right * (2. * u - 1.) + up * (0.74 - 1.48 * v);
                    let point = center + (q + out * 0.21) * radius;
                    // Transfer the gradient of a flattened ellipsoid at the bough
                    // tip. All intersecting sprays sample the same light volume.
                    let gradient = (point - tip) * Vec3::new(1., 1.6, 1.);
                    let normal = (gradient + Vec3::Y * 0.94 + along * 0.22).normalize();
                    crown.positions.push(point.to_array());
                    crown.normals.push(normal.to_array());
                    crown.colors.push(tint);
                    uvs.push([u, v]);
                }
            }
        }
    }
    if drey {
        brush.drey();
    }
    Tree {
        trunk: lower.finish(),
        boughs: brush.finish(),
        crown: crown
            .finish()
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs),
    }
}

const FLOWER: u32 = 0xffe588;
const PETAL_M: f32 = 0.09;
/// Half the angle of one meadow petal. Five of 44 degrees leave 28 between.
const PETAL_HALF_RAD: f32 = 22. * std::f32::consts::PI / 180.;
/// Bloom radius of a posy sprig, and the smaller one that keeps the window
/// box's close-set heads apart.
const BLOOM_M: f32 = 0.084;
const BOX_BLOOM_M: f32 = 0.052;
/// Two blade colours and the warm tip of meadow grass.
const GRASS: [u32; 3] = [0x41604a, 0x74854f, 0x9da06a];

/// Depth of a tuft's roots. The outer blades stand 0.8 m from the pivot, so
/// shallower ones would lift out of the ground on the windward side.
const ROOT_M: f32 = 0.15;

const FAN_SEGMENTS: usize = 5;
/// Half the angle of one bracket fan. Short of a half turn, so that no edge of
/// its lip lies along the wood.
const FAN_HALF_RAD: f32 = 70. * std::f32::consts::PI / 180.;
/// How far a fan's roots sit inside the log, along the facet's normal.
const FUNGUS_EMBED_M: f32 = 0.004;
/// Turn around the log from a fan's upper root to its lower one.
const UNDER_ROOT_RAD: f32 = 0.05;
const FUNGUS_DROOP_M: f32 = 0.003;

/// The tapered log of the meadow, lying along X about its own axis.
fn fallen_log(turkeytail: bool) -> Mesh {
    let mut log = Brush::default();
    log.tier(-Vec3::X, Vec3::X, 0.2, 0.17, 0x724440);
    if turkeytail {
        log.turkeytails();
    }
    log.finish()
}

/// A grazed tuft: every blade is bitten off blunt at its own height, and few
/// flower heads are left. Roots are buried as deep as those of `tuft`.
fn cropped_tuft(palette: [u32; 3]) -> Mesh {
    const BLADES: usize = 56;
    const BITE_SLANT_M: f32 = 0.013;
    let mut brush = Brush::default();
    for i in 0..BLADES {
        let angle = i as f32 * 2.4;
        let lean = Vec3::new(angle.cos(), 0., angle.sin());
        // Fewer blades than a tall tuft, spread over the same footprint.
        let foot = lean * (0.8 * i as f32 / BLADES as f32) - Vec3::Y * 0.053;
        let edge = lean.cross(Vec3::Y) * 0.054;
        let cut = foot + lean * 0.14 + Vec3::Y * (0.14 + 0.016 * (i % 7) as f32);
        let knee = foot.lerp(cut, 0.57) - lean * 0.03;
        let (a, b) = (knee - edge * 0.8, knee + edge * 0.8);
        let slant = Vec3::Y * [BITE_SLANT_M, -BITE_SLANT_M][i % 2];
        let (c, d) = (cut - edge * 0.61 - slant, cut + edge * 0.61 + slant);
        let foot = foot + (foot - knee) * (ROOT_M + foot.y) / (knee.y - foot.y);
        brush.triangle([foot - edge, foot + edge, a], palette[i % 3]);
        brush.triangle([a, foot + edge, b], palette[i % 3]);
        brush.triangle([a, b, c], palette[1]);
        brush.triangle([c, b, d], palette[1]);
        if i % 21 == 0 {
            brush.flower(cut);
        }
    }
    brush.finish()
}

/// Half the width of an ungrazed blade at its foot, turned square to its lean.
fn blade_edge(i: usize) -> Vec3 {
    let angle = i as f32 * 2.4;
    Vec3::new(angle.cos(), 0., angle.sin()).cross(Vec3::Y) * 0.054
}

/// Buried foot, knee and tip along the middle of blade `i` of `tuft`.
fn blade(i: usize) -> [Vec3; 3] {
    let angle = i as f32 * 2.4;
    let lean = Vec3::new(angle.cos(), 0., angle.sin());
    let foot = lean * (i as f32 / 80.) - Vec3::Y * 0.053;
    let tip = foot + lean * 0.21 + Vec3::Y * (0.18 + 0.041 * (i % 7) as f32);
    let knee = foot.lerp(tip, 0.57) - lean * 0.062;
    // Carry the lower blade on down along its own line.
    let foot = foot + (foot - knee) * (ROOT_M + foot.y) / (knee.y - foot.y);
    [foot, knee, tip]
}

/// An ungrazed tuft with tapered blades and warm tips.
fn tuft(palette: [u32; 3]) -> Mesh {
    let mut brush = Brush::default();
    brush.tuft_blades(palette);
    brush.finish()
}

/// The blade of `tuft` that carries froth: a tall, outer one with no flower.
const FROTH_BLADE: usize = 62;
/// Dull pearl, a shade apart for each lobe.
const FROTH: [u32; 3] = [0xc8cabd, 0xbfc2b6, 0xd0d1c4];
/// Height of a lobe over its radius, so the tall sward's lift rounds it out.
const FROTH_SQUASH: f32 = 0.6;

/// A tall tuft with spittlebug froth ("cuckoo spit") at one blade's knee: three
/// lobes that overlap, each with the blade running through its middle.
fn frothed_tuft(palette: [u32; 3]) -> Mesh {
    let mut brush = Brush::default();
    brush.tuft_blades(palette);
    let [foot, knee, tip] = blade(FROTH_BLADE);
    let across = blade_edge(FROTH_BLADE).normalize();
    let up = (tip - knee).normalize();
    let down = (foot - knee).normalize();
    for (centre, radius, rgb) in [
        (knee, 0.032, FROTH[0]),
        (knee + up * 0.022 + across * 0.007, 0.027, FROTH[1]),
        (knee + down * 0.019 - across * 0.008, 0.024, FROTH[2]),
    ] {
        brush.lobe(centre, radius, rgb);
    }
    brush.finish()
}

const BLOOMS: [u32; 3] = [0xff4571, 0xffedbb, 0xff82ac];

// Every leaf and bloom is a closed solid so the box can join a facade batch.
pub(crate) fn flower_box() -> Mesh {
    let mut box_mesh = Brush::default();
    for i in 0..15 {
        let x = i as f32 * 0.075 - 0.53;
        let foot = Vec3::X * x;
        // Neighbours alternate between a tall back row and a low front one.
        let (depth, height) = [(-0.07, 0.3), (0.03, 0.25)][i % 2];
        let lean = Vec3::new(0.02, height + 0.03 * (14. * x).cos(), 0.08);
        box_mesh.sized_sprig(foot + Vec3::Z * depth, lean, BLOOMS[i % 3], BOX_BLOOM_M);
    }
    box_mesh.finish()
}

/// A round clump of the flower box's sprigs, about 0.35 m across.
pub(crate) fn posy() -> Mesh {
    const POSY_BLOOMS: [u32; 3] = [BLOOMS[0], 0xffa353, BLOOMS[2]];
    let mut clump = Brush::default();
    clump.sprig(Vec3::ZERO, Vec3::Y * 0.3, POSY_BLOOMS[1]);
    for i in 0..6 {
        let (sin, cos) = (TAU * i as f32 / 6.).sin_cos();
        let out = Vec3::new(sin, 0., cos);
        let height = [0.17, 0.23][i % 2];
        clump.sprig(
            out * 0.05,
            out * 0.06 + Vec3::Y * height,
            POSY_BLOOMS[i % 3],
        );
    }
    clump.finish()
}

pub(crate) fn water(region: &Region) -> Option<Mesh> {
    let mut brush = Brush::default();
    let side = usize::from(region.side);
    let step = region.spacing_mm as f32 / 1000.;
    for z in 0..side - 1 {
        for x in 0..side - 1 {
            let i = z * side + x;
            let corners = [i, i + side, i + side + 1, i + 1];
            // V2 has a single water level. Extend to dry vertices so terrain
            // depth clips the surface precisely along the sloping bank.
            let Some(level) = corners.iter().find_map(|&k| region.water_mm[k]) else {
                continue;
            };
            let [a, b, c, d] = corners.map(|k| {
                Vec3::new(
                    (k % side) as f32 * step,
                    level as f32 / 1000.,
                    (k / side) as f32 * step,
                )
            });
            // Match HeightMapMeshBuilder's diagonal, including signed depths
            // on the dry side so the interpolated zero follows the actual bank.
            let [da, db, dc, dd] = corners.map(|k| (level - region.heights_mm[k]) as f32 / 1000.);
            brush.surface([a, b, d], [da, db, dd]);
            brush.surface([d, b, c], [dd, db, dc]);
        }
    }
    (!brush.positions.is_empty()).then(|| brush.finish())
}

/// One flat sheet across a distant region. It is deep everywhere, so the shader
/// draws no shoreline foam along the region's edges.
pub(crate) fn lake(span_m: f32, level_m: f32) -> Mesh {
    const DEEP_M: f32 = 0.83;
    let mut lake = Brush::default();
    let [a, b, c, d] = [[0., 0.], [0., 1.], [1., 1.], [1., 0.]]
        .map(|[x, z]| Vec3::new(x * span_m, level_m, z * span_m));
    lake.surface([a, b, d], [DEEP_M; 3]);
    lake.surface([d, b, c], [DEEP_M; 3]);
    lake.finish()
}

pub fn pool(radius: f32) -> Mesh {
    let mut pool = Brush::default();
    let rim = |i: usize| {
        let angle = TAU * (i % 80) as f32 / 80.;
        Vec3::new(angle.sin(), 0., angle.cos()) * radius
    };
    for i in 0..80 {
        pool.surface([Vec3::ZERO, rim(i), rim(i + 1)], [0.83, 0., 0.]);
    }
    pool.finish()
}

const GRASS_CELL_M: f32 = 0.5;
const GRASS_PAVING_MARGIN_M: f32 = 0.48;

#[derive(bevy::ecs::system::SystemParam)]
pub struct GrassAssets<'w> {
    styles: ResMut<'w, Assets<bevy_grass::GrassStyle>>,
    images: ResMut<'w, Assets<Image>>,
}

impl GrassAssets<'_> {
    pub fn plant(
        mut self,
        commands: &mut Commands,
        valley: &Valley,
        region: &Region,
        cached: Option<&bevy_grass::GrassField>,
    ) {
        use bevy_grass::{GrassField, GrassFieldOverrides, GrassStyle};
        let span = (region.side - 1) as f32 * valley.ground.scale();
        let center = Vec2::splat(span * 0.5);
        let field = cached.cloned().unwrap_or_else(|| {
            // Field samplers receive offsets from the center. Region samples
            // start at the corner, exactly like the rendered height map.
            let mut style = GrassStyle::CEL_FIELD;
            style.blade.width = 0.047;
            style.density = 39.;
            // Rounding to two bands turned every blade in deep shade pure black.
            style.toon_bands = 0;
            style.blade.root_color = Color::srgb(0.13, 0.21, 0.17);
            style.blade.tip_color = Color::srgb(0.47, 0.54, 0.32);
            style.variation.patch_color = Color::srgb(0.88, 0.87, 0.66);
            style.ground_tint.color = Color::srgb(0.27, 0.32, 0.22);
            let mask = GrassMask::new(valley, region, span);
            GrassField::new(Vec2::splat(span), style, &mut self.styles)
                .with_ground_from_fn(&mut self.images, GRASS_CELL_M, |p| {
                    valley.point(p + center).y
                })
                .with_density_from_fn(&mut self.images, GRASS_CELL_M, |p| {
                    mask.density(valley, region, p + center)
                })
        });
        commands.spawn((
            crate::RegionVisual,
            field,
            Transform::from_xyz(center.x, 0., center.y),
            GrassFieldOverrides {
                height_scale: 0.52,
                wind_scale: 0.85,
                ..default()
            },
        ));
    }
}

fn paving_bounds(region: &Region, margin_m: f32) -> impl Iterator<Item = (Vec2, Vec2)> {
    region
        .settlement
        .roads
        .iter()
        .chain(&region.settlement.plaza)
        .map(move |p| {
            let center = Vec3::from_array(p.centre.metres()).xz();
            let half = Vec2::from_array(p.size_xz_mm.map(|mm| mm as f32 / 2000. + margin_m));
            (center, half)
        })
}

pub(crate) fn paved(region: &Region, xz: Vec2, margin_m: f32) -> bool {
    paving_bounds(region, margin_m).any(|(center, half)| (xz - center).abs().cmple(half).all())
}

/// Rasterize each footprint only over its own cells on a cold field build.
/// The mask is discarded once bevy_grass has sampled the density image.
struct GrassMask {
    side: usize,
    blocked: Vec<bool>,
    #[cfg(test)]
    tests: usize,
}

impl GrassMask {
    fn new(valley: &Valley, region: &Region, span: f32) -> Self {
        let side = (span / GRASS_CELL_M).ceil() as usize;
        let mut mask = Self {
            side,
            blocked: vec![false; side * side],
            #[cfg(test)]
            tests: 0,
        };
        for (center, half) in paving_bounds(region, GRASS_PAVING_MARGIN_M) {
            mask.stamp(center, half);
        }
        // facade::door gives cottages and forges the same three 1.55 m
        // treads ending 0.89 m past +Z. Include the bilinear filter support.
        const STEP_HALF_M: Vec2 = Vec2::new(1.55 / 2., 0.89 / 2.);
        for (center, half) in valley.house_bounds() {
            mask.stamp(center, half + Valley::HOUSE_CLEARANCE_M);
            let steps = center + Vec2::Y * (half.y + STEP_HALF_M.y);
            mask.stamp(steps, STEP_HALF_M + GRASS_CELL_M);
        }
        mask
    }

    fn stamp(&mut self, center: Vec2, half: Vec2) {
        // Round outwards, then use the same inclusive centre test as paved/clear.
        let lo = ((center - half) / GRASS_CELL_M).floor().as_uvec2();
        let hi = ((center + half) / GRASS_CELL_M)
            .ceil()
            .as_uvec2()
            .min(UVec2::splat(self.side as u32));
        for z in lo.y..hi.y {
            for x in lo.x..hi.x {
                let p = (Vec2::new(x as f32, z as f32) + 0.5) * GRASS_CELL_M;
                #[cfg(test)]
                {
                    self.tests += 1;
                }
                if (p - center).abs().cmple(half).all() {
                    self.blocked[z as usize * self.side + x as usize] = true;
                }
            }
        }
    }

    fn density(&self, valley: &Valley, region: &Region, xz: Vec2) -> f32 {
        let cell = (xz / GRASS_CELL_M).as_uvec2();
        if self.blocked[cell.y as usize * self.side + cell.x as usize] {
            return 0.;
        }
        ground_density(valley, region, xz)
    }
}

fn ground_density(valley: &Valley, region: &Region, xz: Vec2) -> f32 {
    let cell = (xz / valley.ground.scale()).floor().as_uvec2();
    let side = usize::from(region.side);
    let i = cell.y as usize * side + cell.x as usize;
    let corners = [i, i + 1, i + side, i + side + 1];
    if corners.iter().any(|&k| region.water_mm[k].is_some()) {
        return 0.;
    }
    let meadow = (xz - Vec3::from_array(region.settlement.centre.metres()).xz())
        .abs()
        .max_element();
    let weight = corners
        .map(|k| region.biome_weights[k][0] as f32)
        .iter()
        .sum::<f32>()
        / (4. * 255.);
    weight.max(((25. - meadow) / 5.).clamp(0., 1.) * 0.8)
}

pub(crate) struct Verge {
    pub at: Vec3,
    pub tree: bool,
    right: bool,
}

/// Planting beside the streets, outside every walking lane and doorway.
pub(crate) fn verge(valley: &Valley, region: &Region) -> Vec<Verge> {
    let plaza = Vec3::from_array(region.settlement.centre.metres()).xz();
    let mut plants = vec![];
    for road in &region.settlement.roads {
        let [w, d] = road.size_xz_mm.map(|n| n as f32 / 1000.);
        let (along, across) = if w > d {
            (Vec2::X, Vec2::Y)
        } else {
            (Vec2::Y, Vec2::X)
        };
        for i in 0..w.max(d) as i32 {
            for sign in [-1., 1.] {
                let offset =
                    along * (i as f32 - w.max(d) * 0.5) + across * sign * (w.min(d) * 0.5 + 0.73);
                let xz = Vec3::from_array(road.centre.metres()).xz() + offset;
                if !valley.clear(xz) || paved(region, xz, 0.6) {
                    continue;
                }
                plants.push(Verge {
                    at: valley.point(xz),
                    tree: i % 12 == 2 && xz.distance(plaza) > 5.,
                    right: sign > 0.,
                });
            }
        }
    }
    plants
}

/// One tree in region coordinates, in metres and radians.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TreeSite {
    pub at: Vec3,
    pub scale: f32,
    pub yaw: f32,
    pub evergreen: bool,
}

impl TreeSite {
    fn new(at: Vec3, scale: f32, evergreen: bool) -> Self {
        Self {
            at,
            scale,
            yaw: yaw(at),
            evergreen,
        }
    }

    pub(crate) fn pose(&self) -> Transform {
        Transform::from_translation(self.at)
            .with_rotation(Quat::from_rotation_y(self.yaw))
            .with_scale(Vec3::splat(self.scale))
    }
}

fn yaw(at: Vec3) -> f32 {
    at.x + at.z * 0.72
}

/// Scale of the scatter site at index `i` in its zone.
fn varied(scale: f32, i: usize) -> f32 {
    scale * (0.85 + (i % 7) as f32 * 0.06)
}

/// Spacing of the noise lattice that groups meadow tufts into short and tall
/// patches. Coarse against the scatter, and no divisor of a region's span.
const SWARD_PATCH_MM: i64 = 11_300;
/// Extra height of meadow tufts, so both profiles show above the grass field.
/// Tall ones get more: with few tufts in a region, their random sizes could
/// otherwise hide the difference.
const SHORT_LIFT: f32 = 1.5;
const TALL_LIFT: f32 = 1.65;

/// How a meadow tuft stands. Drawn from its world position alone, so it is the
/// same on every visit and says nothing about the region's grazing stock.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Sward {
    tall: bool,
    /// Height over width of the tuft.
    stretch: f32,
}

impl Sward {
    fn new(region: &Region, site: PositionMm) -> Self {
        let [x, z] = world_mm(region, site);
        let tall = sward_noise(x, z) > 0.5;
        let lift = if tall { TALL_LIFT } else { SHORT_LIFT };
        Self {
            tall,
            stretch: lift * (0.92 + 0.16 * unit_hash(x, z)),
        }
    }
}

/// World millimetres of a site, the same from either side of a region edge.
fn world_mm(region: &Region, PositionMm([x, _, z]): PositionMm) -> [i64; 2] {
    let span_mm = i64::from(region.side - 1) * i64::from(region.spacing_mm);
    [(region.id.x, x), (region.id.z, z)].map(|(id, mm)| i64::from(id) * span_mm + i64::from(mm))
}

/// Keeps the draw for turkeytail brackets apart from the other hashes.
const TURKEYTAIL_SALT: i64 = 0x7475_726b_6579;

/// Whether the fallen log at this site carries turkeytail brackets: about one in
/// four, from its world position alone.
fn turkeytail(region: &Region, site: PositionMm) -> bool {
    let [x, z] = world_mm(region, site);
    unit_hash(x ^ TURKEYTAIL_SALT, z) < 0.25
}

/// Keeps the draw for squirrel dreys apart from the other hashes.
const DREY_SALT: i64 = 0x6472_6579;

/// Whether the scattered blossom tree at this site holds a drey: about one in
/// eight, from its world position alone.
fn dreyed(region: &Region, site: PositionMm) -> bool {
    let [x, z] = world_mm(region, site);
    unit_hash(x ^ DREY_SALT, z) < 0.125
}

/// Keeps the draw for spittlebug froth apart from the other hashes.
const FROTH_SALT: i64 = 0x0066_726f_7468;

/// Whether the tall meadow tuft at this site carries froth: about one in
/// sixteen, from its world position alone.
fn frothed(region: &Region, site: PositionMm) -> bool {
    let [x, z] = world_mm(region, site);
    unit_hash(x ^ FROTH_SALT, z) < 0.0625
}

/// Value noise from 0 to 1 over world millimetres, continuous across regions.
fn sward_noise(x_mm: i64, z_mm: i64) -> f32 {
    let split = |mm: i64| {
        let t = mm.rem_euclid(SWARD_PATCH_MM) as f32 / SWARD_PATCH_MM as f32;
        (mm.div_euclid(SWARD_PATCH_MM), t * t * (3. - 2. * t))
    };
    let ((x, u), (z, v)) = (split(x_mm), split(z_mm));
    let row = |z| unit_hash(x, z).lerp(unit_hash(x + 1, z), u);
    row(z).lerp(row(z + 1), v)
}

/// A fixed number from 0 to 1 for each integer pair (SplitMix64 finalizer).
fn unit_hash(x: i64, z: i64) -> f32 {
    let mut n = (x as u64)
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add((z as u64).wrapping_mul(0xd1b5_4a32_d192_ed03));
    n = (n ^ (n >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    n = (n ^ (n >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((n ^ (n >> 31)) >> 40) as f32 / (1_u32 << 24) as f32
}

/// The scattered trees of a region, each with the site it grows on.
fn scattered_trees(region: &Region) -> impl Iterator<Item = (PositionMm, TreeSite)> {
    region.scatter.iter().flat_map(|zone| {
        zone.foliage_sites
            .iter()
            .enumerate()
            .filter_map(move |(i, site)| {
                let (scale, evergreen) = match zone.biome {
                    Biome::Snow => (0.73, true),
                    Biome::Grass if i % 5 == 0 => (1.1, false),
                    _ => return None,
                };
                let at = site.metres().into();
                Some((*site, TreeSite::new(at, varied(scale, i), evergreen)))
            })
    })
}

/// The trees planted along a region's streets.
fn verge_trees(region: &Region) -> impl Iterator<Item = TreeSite> {
    verge(&Valley::new(region), region)
        .into_iter()
        .filter(|plant| plant.tree)
        .map(|plant| TreeSite::new(plant.at, 0.73, !plant.right))
}

/// Every tree in the region: scattered first, then the ones along its streets.
/// The active region and the horizon both plant from this list.
pub(crate) fn tree_sites(region: &Region) -> Vec<TreeSite> {
    scattered_trees(region)
        .map(|(_, tree)| tree)
        .chain(verge_trees(region))
        .collect()
}

pub fn plant(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<Paint>,
    valley: &Valley,
    region: &Region,
) {
    if let Some(surface) = water(region) {
        commands.spawn((
            crate::RegionVisual,
            Mesh3d(meshes.add(surface)),
            MeshMaterial3d(materials.add(Paint::WATER)),
            bevy::light::NotShadowCaster,
        ));
    }
    let paint = materials.add(Paint::MEADOW);
    let leaves = materials.add(Paint::LEAVES);
    let bark = materials.add(Paint::TIMBER);
    let [blossom, fir] = [false, true].map(|evergreen| {
        let tree = tree(evergreen);
        [tree.trunk, tree.boughs, tree.crown].map(|mesh| meshes.add(mesh))
    });
    let grass = meshes.add(tuft(GRASS));
    let grazed = meshes.add(cropped_tuft(GRASS));
    let sage = meshes.add(tuft([0x365950, 0x64806b, 0x93a283]));
    let stone = meshes.add(Sphere::new(1.).mesh().ico(0).unwrap());
    let rock = materials.add(Paint::PLASTER.tinted(0x707997));
    let wood = meshes.add(fallen_log(false));
    // Baked only for a region that has a log to carry it.
    let mut bracketed = None;
    let stand = |at: Vec3, scale: Vec3| {
        Transform::from_translation(at)
            .with_rotation(Quat::from_rotation_y(yaw(at)))
            .with_scale(scale)
    };
    let place = |commands: &mut Commands, mesh: &Handle<Mesh>, mat: &Handle<Paint>, pose| {
        let piece = (
            crate::RegionVisual,
            Mesh3d(mesh.clone()),
            MeshMaterial3d(mat.clone()),
            pose,
        );
        commands.spawn(piece).id()
    };
    // Trees come from the same two lists as `tree_sites`; the rest of the
    // scatter is only drawn here. Only a scattered blossom tree can hold a drey,
    // in boughs baked for a region that has one.
    let mut nested = None;
    let scattered = scattered_trees(region).map(|(at, tree)| (Some(at), tree));
    let verges = verge_trees(region).map(|tree| (None, tree));
    for (scatter_at, site) in scattered.chain(verges) {
        let [trunk, boughs, crown] = if site.evergreen { &fir } else { &blossom };
        let boughs = if !site.evergreen && scatter_at.is_some_and(|at| dreyed(region, at)) {
            nested.get_or_insert_with(|| meshes.add(tree_with(false, true).boughs))
        } else {
            boughs
        };
        let pose = site.pose();
        place(commands, trunk, &bark, pose);
        for (mesh, mat) in [(boughs, &bark), (crown, &leaves)] {
            let id = place(commands, mesh, mat, pose);
            let sway = Sway::new(Hold::Crown, pose, self::trunk(JOINT_T));
            commands.entity(id).insert(sway);
        }
    }
    let sprout = |commands: &mut Commands, mesh: &Handle<Mesh>, at: Vec3, scale: Vec3| {
        let pose = stand(at, scale);
        let id = place(commands, mesh, &paint, pose);
        let sway = Sway::new(Hold::Tuft, pose, Vec3::ZERO);
        commands.entity(id).insert(sway);
    };
    // Baked only for a region that has a tall tuft to carry it.
    let mut frothy = None;
    for zone in &region.scatter {
        for (i, site) in zone.foliage_sites.iter().enumerate() {
            let (mesh, scale) = match zone.biome {
                Biome::Snow => continue,
                Biome::Grass if i % 5 == 0 => continue,
                Biome::Rock => (&sage, Vec3::splat(0.45)),
                Biome::Dirt => (&sage, Vec3::splat(0.84)),
                Biome::Grass => {
                    let sward = Sward::new(region, *site);
                    let mesh = if !sward.tall {
                        &grazed
                    } else if frothed(region, *site) {
                        frothy.get_or_insert_with(|| meshes.add(frothed_tuft(GRASS)))
                    } else {
                        &grass
                    };
                    (mesh, Vec3::new(1., sward.stretch, 1.))
                }
            };
            sprout(commands, mesh, site.metres().into(), scale * varied(1., i));
        }
        for site in &zone.prop_sites {
            let p = Vec3::from_array(site.metres());
            if zone.prop == "fallen_log" {
                let log = if zone.biome == Biome::Grass && turkeytail(region, *site) {
                    bracketed.get_or_insert_with(|| meshes.add(fallen_log(true)))
                } else {
                    &wood
                };
                place(commands, log, &bark, stand(p + Vec3::Y * 0.15, Vec3::ONE));
            } else {
                let scale = match zone.biome {
                    Biome::Snow => Vec3::new(0.27, 1.05, 0.27),
                    Biome::Rock => Vec3::new(1., 0.74, 0.85),
                    _ => Vec3::new(0.36, 0.19, 0.28),
                };
                place(commands, &stone, &rock, stand(p, scale));
            }
        }
    }
    // The generator deliberately excludes the village apron from scatter.
    for Verge { at, .. } in verge(valley, region) {
        sprout(commands, &grass, at, Vec3::splat(0.79));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_street_posies_replace_cream_with_honey() {
        fn colors(mesh: &Mesh) -> &[[f32; 4]] {
            let Some(bevy::mesh::VertexAttributeValues::Float32x4(colors)) =
                mesh.attribute(Mesh::ATTRIBUTE_COLOR)
            else {
                panic!("missing sprig colors");
            };
            colors
        }

        let mut stock = Brush::default();
        stock.sprig(Vec3::ZERO, Vec3::Y * 0.3, 0xffedbb);
        for i in 0..6 {
            let (sin, cos) = (TAU * i as f32 / 6.).sin_cos();
            let out = Vec3::new(sin, 0., cos);
            let height = [0.17, 0.23][i % 2];
            stock.sprig(out * 0.05, out * 0.06 + Vec3::Y * height, BLOOMS[i % 3]);
        }
        let mesh = posy();
        assert_eq!(mesh.primitive_topology(), PrimitiveTopology::TriangleList);
        assert!(mesh.indices().is_none());
        assert_eq!(mesh.count_vertices(), 1_260);
        assert_eq!(mesh.count_vertices() / 3, 420);
        for (attribute, expected) in [
            (Mesh::ATTRIBUTE_POSITION, stock.positions),
            (Mesh::ATTRIBUTE_NORMAL, stock.normals),
        ] {
            let actual = mesh.attribute(attribute).unwrap().as_float3().unwrap();
            assert_eq!(actual.len(), expected.len());
            for (a, b) in actual.iter().zip(expected) {
                assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
            }
        }

        let [green, pink, cream, rose, honey] = [
            [0x39, 0x80, 0x58],
            [0xff, 0x45, 0x71],
            [0xff, 0xed, 0xbb],
            [0xff, 0x82, 0xac],
            [0xff, 0xa3, 0x53],
        ]
        .map(|[r, g, b]| Color::srgb_u8(r, g, b).to_linear().to_f32_array());
        let painted = colors(&mesh);
        assert_eq!(painted.len(), 1_260);
        for (color, count) in [(green, 84), (pink, 336), (rose, 336), (honey, 504)] {
            assert_eq!(painted.iter().filter(|&&c| c == color).count(), count);
        }
        for (&actual, original) in painted.iter().zip(stock.colors) {
            assert_eq!(actual, if original == cream { honey } else { original });
        }

        let window = flower_box();
        assert_eq!(colors(&window).len(), 15 * 180);
        for (i, sprig) in colors(&window).as_chunks::<180>().0.iter().enumerate() {
            assert_eq!(sprig[..12], [green; 12]);
            assert_eq!(sprig[12..], [[pink, cream, rose][i % 3]; 168]);
        }
    }

    #[test]
    fn only_the_iron_writer_clears_vertex_alpha() {
        let points = [Vec3::ZERO, Vec3::X, Vec3::Y];
        let mut brush = Brush::default();
        brush.triangle(points, 0x2f3036);
        brush.surface(points, [0., 0.5, 1.]);
        brush.iron_triangle(points, 0x2f3036);
        let alphas: Vec<_> = brush.colors.iter().map(|c| c[3]).collect();
        assert_eq!(alphas, [1., 1., 1., 1., 1., 1., 0., 0., 0.]);
        // The mask leaves the color, normal and position alone.
        for i in 0..3 {
            assert_eq!(brush.colors[i][..3], brush.colors[i + 6][..3]);
            assert_eq!(brush.normals[i], brush.normals[i + 6]);
            assert_eq!(brush.positions[i], brush.positions[i + 6]);
        }
    }

    #[test]
    fn shared_meshes_have_finite_unit_normals_and_complete_colors() {
        let [blossom, fir] = [false, true].map(tree);
        for canopy in [&blossom.crown, &fir.crown] {
            assert_eq!(
                canopy.attribute(Mesh::ATTRIBUTE_UV_0).unwrap().len(),
                canopy.count_vertices()
            );
        }
        for mesh in [
            blossom.trunk,
            blossom.boughs,
            blossom.crown,
            fir.trunk,
            fir.boughs,
            fir.crown,
            flower_box(),
            tuft([0x629650; 3]),
            cropped_tuft([0x629650; 3]),
            pool(1.76),
        ] {
            let count = mesh.count_vertices();
            assert!(count > 0 && count % 3 == 0);
            let normals = mesh
                .attribute(Mesh::ATTRIBUTE_NORMAL)
                .unwrap()
                .as_float3()
                .unwrap();
            assert_eq!(normals.len(), count);
            assert!(normals.iter().all(|&n| Vec3::from_array(n).is_normalized()));
            assert_eq!(mesh.attribute(Mesh::ATTRIBUTE_COLOR).unwrap().len(), count);
        }
    }

    fn points(mesh: &Mesh) -> Vec<Vec3> {
        let positions = mesh.attribute(Mesh::ATTRIBUTE_POSITION).unwrap();
        let positions = positions.as_float3().unwrap();
        positions.iter().copied().map(Vec3::from_array).collect()
    }

    /// Full leans in every direction, as rotations.
    fn leans(hold: Hold) -> impl Iterator<Item = Quat> {
        (0..32).map(move |i| {
            let axis = Quat::from_rotation_y(i as f32 * std::f32::consts::TAU / 32.) * Vec3::X;
            Quat::from_axis_angle(axis, hold.limit_rad())
        })
    }

    /// Height of the highest blade root of a scaled tuft over every full lean.
    fn highest_root(tuft: &[Vec3], scale: Vec3) -> f32 {
        // The buried end of each blade is its lowest pair of corners.
        let roots: Vec<_> = tuft.iter().filter(|p| p.y < -ROOT_M + 0.01).collect();
        assert!(roots.len() >= 6, "{}", roots.len());
        leans(Hold::Tuft)
            .flat_map(|lean| roots.iter().map(move |&&root| (lean * (root * scale)).y))
            .fold(f32::MIN, f32::max)
    }

    #[test]
    fn a_full_lean_never_lifts_tuft_roots_out_of_the_ground() {
        for mesh in [tuft(GRASS), cropped_tuft(GRASS)] {
            let top = highest_root(&points(&mesh), Vec3::ONE);
            println!("highest root at a full lean: {top:.3} m");
            assert!(top < 0.);
        }
    }

    fn median(mut values: Vec<f32>) -> f32 {
        values.sort_by(f32::total_cmp);
        values[values.len() / 2]
    }

    /// Highest point of each blade, without its flower.
    fn blade_tips(mesh: &Mesh, blade_triangles: usize) -> Vec<f32> {
        let Some(bevy::mesh::VertexAttributeValues::Float32x4(colors)) =
            mesh.attribute(Mesh::ATTRIBUTE_COLOR)
        else {
            panic!("missing colors")
        };
        let [_, r, g, b] = FLOWER.to_be_bytes();
        let flower = Color::srgb_u8(r, g, b).to_linear().to_f32_array();
        let blades: Vec<_> = points(mesh)
            .into_iter()
            .zip(colors)
            .filter(|(_, color)| **color != flower)
            .map(|(p, _)| p.y)
            .collect();
        assert_eq!(blades.len() % (blade_triangles * 3), 0);
        blades
            .chunks(blade_triangles * 3)
            .map(|blade| {
                // Every blade is rooted, so none floats or is cut from its foot.
                assert!(blade.iter().any(|&y| (y + ROOT_M).abs() < 1e-4));
                blade.iter().copied().fold(f32::MIN, f32::max)
            })
            .collect()
    }

    /// A tuft as planted: mesh, pose and sway pivot.
    type Planted = (Handle<Mesh>, Transform, Vec3);

    /// Tufts and tree crowns that `plant` spawns, in order, with their meshes.
    fn planted(region: &Region, valley: &Valley) -> (Assets<Mesh>, Vec<Planted>, Vec<Transform>) {
        let mut world = World::new();
        let mut meshes = Assets::<Mesh>::default();
        let mut paints = Assets::<Paint>::default();
        plant(
            &mut world.commands(),
            &mut meshes,
            &mut paints,
            valley,
            region,
        );
        world.flush();
        let (mut tufts, mut crowns) = (vec![], vec![]);
        for (mesh, pose, sway) in world.query::<(&Mesh3d, &Transform, &Sway)>().iter(&world) {
            assert_eq!(sway.rest, *pose);
            match sway.hold {
                Hold::Tuft => tufts.push((mesh.0.clone(), *pose, sway.pivot)),
                // Boughs and crown of one tree share a pose.
                _ => crowns.push(*pose),
            }
        }
        (meshes, tufts, crowns)
    }

    #[test]
    fn pasture_sward_mixes_two_profiles_on_the_baseline_sites_for_24_seeds() {
        const SEEDS: u64 = 24;
        const MIN_RATIO: f32 = 1.6;
        let (tall_mesh, short_mesh) = (tuft(GRASS), cropped_tuft(GRASS));
        let triangles = |mesh: &Mesh| mesh.count_vertices() / 3;
        let baseline_triangles = triangles(&tall_mesh);
        assert_eq!(baseline_triangles, 242);
        assert!(triangles(&short_mesh) <= baseline_triangles);
        let (tall_tips, short_tips) = (blade_tips(&tall_mesh, 3), blade_tips(&short_mesh, 4));
        let mesh_ratio = median(tall_tips.clone()) / median(short_tips.clone());
        println!("sward mesh: tall / short median tip = {mesh_ratio:.3}");
        assert!(mesh_ratio >= MIN_RATIO);
        let [tall_points, short_points] = [&tall_mesh, &short_mesh].map(points);

        let (mut seeds, mut before, mut after) = (0, 0, 0);
        let (mut shorts, mut talls) = (vec![], vec![]);
        let (mut agree, mut pairs) = (0, 0);
        let mut worst_ratio = f32::MAX;
        for seed in 0..SEEDS {
            seeds += 1;
            let id = elnath_core::RegionId {
                seed,
                ..crate::REGION
            };
            let region = elnath_worldgen::generate(id).unwrap().region;
            let valley = Valley::new(&region);
            let verge = verge(&valley, &region);

            // The selection as it was before the profiles: position and width.
            let (mut sites, mut trees) = (vec![], vec![]);
            for zone in &region.scatter {
                for (i, site) in zone.foliage_sites.iter().enumerate() {
                    let at = Vec3::from_array(site.metres());
                    let size = 0.85 + (i % 7) as f32 * 0.06;
                    match zone.biome {
                        Biome::Snow => trees.push(TreeSite::new(at, 0.73 * size, true)),
                        Biome::Grass if i % 5 == 0 => {
                            trees.push(TreeSite::new(at, 1.1 * size, false));
                        }
                        Biome::Grass => sites.push((at, size, true)),
                        Biome::Rock => sites.push((at, 0.45 * size, false)),
                        Biome::Dirt => sites.push((at, 0.84 * size, false)),
                    }
                }
            }
            for plant in &verge {
                sites.push((plant.at, 0.79, false));
                if plant.tree {
                    trees.push(TreeSite::new(plant.at, 0.73, !plant.right));
                }
            }
            assert_eq!(tree_sites(&region), trees, "seed {seed}");

            let (meshes, tufts, crowns) = planted(&region, &valley);
            let poses: Vec<_> = trees.iter().flat_map(|tree| [tree.pose(); 2]).collect();
            assert_eq!(crowns, poses, "seed {seed}");
            assert_eq!(tufts.len(), sites.len(), "seed {seed}");
            let mut shared: Vec<_> = tufts.iter().map(|(mesh, ..)| mesh.id()).collect();
            shared.sort();
            shared.dedup();
            // Meadow, grazed and sage tufts, and at most one with froth.
            assert!(shared.len() <= 4, "seed {seed}");

            let mut meadow = vec![];
            let (mut seed_shorts, mut seed_talls) = (vec![], vec![]);
            for ((mesh, pose, pivot), &(at, size, grass)) in tufts.iter().zip(&sites) {
                assert_eq!(pose.translation, at);
                assert_eq!(*pivot, at);
                assert_eq!(pose.rotation, Quat::from_rotation_y(yaw(at)));
                assert_eq!([pose.scale.x, pose.scale.z], [size; 2]);
                let mesh = meshes.get(mesh).unwrap();
                before += baseline_triangles;
                after += triangles(mesh);
                if !grass {
                    // Sage and the street verge keep their size and shape.
                    assert_eq!(pose.scale.y, size);
                    assert_eq!(points(mesh), tall_points);
                    continue;
                }
                // A frothed tuft is the tall one with its lobes appended.
                let tall = points(mesh).starts_with(&tall_points);
                let (shape, tips, heights) = if tall {
                    (&tall_points, &tall_tips, &mut seed_talls)
                } else {
                    (&short_points, &short_tips, &mut seed_shorts)
                };
                assert!(points(mesh).starts_with(shape));
                heights.extend(tips.iter().map(|y| y * pose.scale.y));
                meadow.push((at.xz(), tall, pose.scale));
            }
            // Roots come nearest the surface on the tuft that is widest for
            // its height. Check that one and the largest of each profile.
            for tall in [false, true] {
                let shape = if tall { &tall_points } else { &short_points };
                let scales = || meadow.iter().filter(|m| m.1 == tall).map(|m| m.2);
                let slender = |s: &Vec3| s.y / s.x;
                let lowest = scales().min_by(|a, b| slender(a).total_cmp(&slender(b)));
                let widest = scales().max_by(|a, b| a.x.total_cmp(&b.x));
                for scale in [lowest, widest] {
                    let root = highest_root(shape, scale.expect("both profiles grow"));
                    assert!(root < 0., "seed {seed}: {root}");
                }
            }
            let share = meadow.iter().filter(|m| m.1).count() as f32 / meadow.len() as f32;
            assert!((0.2..=0.8).contains(&share), "seed {seed}: {share}");
            // Patches, not salt and pepper: neighbours mostly match.
            for (i, a) in meadow.iter().enumerate() {
                for b in &meadow[i + 1..] {
                    if a.0.distance(b.0) < 3. {
                        pairs += 1;
                        agree += usize::from(a.1 == b.1);
                    }
                }
            }
            let ratio = median(seed_talls.clone()) / median(seed_shorts.clone());
            worst_ratio = worst_ratio.min(ratio);
            talls.extend(seed_talls);
            shorts.extend(seed_shorts);
        }
        assert_eq!(seeds, 24);
        let (tall, short) = (median(talls), median(shorts));
        let matching = agree as f32 / pairs as f32;
        println!(
            "sward planted: tall {tall:.3} m / short {short:.3} m = {:.3}, worst seed {worst_ratio:.3}",
            tall / short
        );
        println!(
            "sward triangles: {before} -> {after}; {matching:.3} of {pairs} close pairs match"
        );
        assert!(worst_ratio >= MIN_RATIO);
        assert!(after <= before);
        assert!(matching > 0.7);
    }

    #[test]
    fn pasture_sward_patches_neither_alternate_nor_repeat() {
        const SIDE: i64 = 48;
        let tall = |x: i64, z: i64| {
            let [x, z] = [x, z].map(|i| i * SWARD_PATCH_MM + SWARD_PATCH_MM / 2);
            sward_noise(x, z) > 0.5
        };
        // A checkerboard agrees with its shifts never or always.
        for shift in 1..=16 {
            for [dx, dz] in [[shift, 0], [0, shift], [shift, shift], [shift, -shift]] {
                let same = (0..SIDE * SIDE)
                    .map(|i| (i % SIDE - SIDE / 2, i / SIDE - SIDE / 2))
                    .filter(|&(x, z)| tall(x, z) == tall(x + dx, z + dz))
                    .count() as f32
                    / (SIDE * SIDE) as f32;
                assert!((0.4..0.8).contains(&same), "[{dx}, {dz}]: {same}");
            }
        }
        // The two samples on a shared region edge stand alike.
        let mut west = elnath_worldgen::generate(crate::REGION).unwrap().region;
        let span_mm = i32::from(west.side - 1) * west.spacing_mm as i32;
        let edge = Sward::new(&west, PositionMm([span_mm, 0, 7_310]));
        west.id.x += 1;
        assert_eq!(edge, Sward::new(&west, PositionMm([0, 0, 7_310])));
    }

    #[test]
    fn trunk_roots_flare_where_they_meet_the_ground() {
        for evergreen in [false, true] {
            let trunk_points = points(&tree(evergreen).trunk);
            assert_eq!(trunk_points.len(), JOINT_TIER * 14 * 6);
            let foot = trunk(0.);
            let reach = |p: &Vec3| (p.xz() - foot.xz()).length();
            let (ring, above): (Vec<_>, Vec<_>) =
                trunk_points[..14 * 6].iter().partition(|p| p.y < 0.);
            // The whole widened ring stays buried, so no root edge floats.
            assert_eq!(ring.len(), 14 * 3);
            let wide = ring.iter().map(reach).fold(0., f32::max);
            let narrow = ring.iter().map(reach).fold(f32::MAX, f32::min);
            assert!(wide > 0.4 && wide > narrow * 1.4, "{narrow} {wide}");
            let shaft = above.iter().map(&reach).fold(0., f32::max);
            assert!(wide > shaft * 1.2, "{shaft} {wide}");
        }
    }

    #[test]
    fn root_ring_stays_buried_on_sloped_terrain() {
        // The open foot ring: both ends and the middle of each of its edges.
        let ring: Vec<_> = points(&tree(false).trunk)[..14 * 6]
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[a, b, c]| [[a, b], [b, c], [c, a]])
            .filter(|edge| edge.iter().all(|p| p.y < 0.))
            .flat_map(|[a, b]| [a, a.midpoint(b), b])
            .collect();
        assert_eq!(ring.len(), 14 * 3);
        let (mut sites, mut clearance) = (0, f32::MAX);
        for seed in 0..32 {
            for (x, z) in [(0, 0), (1, 0), (-2, 3), (5, -4)] {
                let id = elnath_core::RegionId { seed, x, z };
                let region = elnath_worldgen::generate(id).unwrap().region;
                let valley = Valley::new(&region);
                for site in tree_sites(&region) {
                    sites += 1;
                    let pose = site.pose();
                    for &p in &ring {
                        let p = pose.transform_point(p);
                        let depth = valley.point(p.xz()).y - p.y;
                        assert!(depth > 0., "{id:?} {:?}: {depth}", site.at);
                        clearance = clearance.min(depth);
                    }
                }
            }
        }
        println!("roots: {sites} trees, least ring depth {clearance:.3} m");
        assert!(sites > 1_000);
    }

    #[test]
    fn only_the_evergreen_crown_tapers_to_a_point() {
        let [blossom, fir] = [false, true].map(|kind| points(&tree(kind).crown));
        assert_eq!([blossom.len(), fir.len()], [1_080; 2]);
        // Cards of one bough stay together: 6 sprays of 3 crossed quads.
        let spread = |cards: &[Vec3]| {
            let centre = cards.iter().sum::<Vec3>() / cards.len() as f32;
            cards
                .iter()
                .map(|p| (p.xz() - centre.xz()).length())
                .fold(0., f32::max)
        };
        let widths: Vec<_> = fir.chunks(108).map(spread).collect();
        assert!(widths.windows(2).all(|w| w[1] < w[0]), "{widths:?}");
        assert!(widths[9] < widths[0] * 0.6, "{widths:?}");
        let widths: Vec<_> = blossom.chunks(108).map(spread).collect();
        // Blossom boughs differ by their own angles, not by height.
        assert!(widths[9] > widths[0] * 0.8, "{widths:?}");
    }

    #[test]
    fn meadow_petals_leave_a_gap_between_neighbours() {
        let tip = Vec3::new(0.3, 0.2, -0.1);
        let mut brush = Brush::default();
        brush.flower(tip);
        let flower = points(&brush.finish());
        assert_eq!(flower.len(), 15);
        let mut sectors: Vec<_> = flower
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&[root, a, b]| {
                assert_eq!(root, tip);
                assert!((a - root).cross(b - root).y > 0., "a petal faces down");
                // Wound to face up, so the second corner leads in plan.
                let [a, b] = [b, a].map(|p| (p - tip).xz());
                assert!(a.angle_to(b) > 0.);
                (a.to_angle().rem_euclid(TAU), a.angle_to(b))
            })
            .collect();
        sectors.sort_by(|a, b| a.0.total_cmp(&b.0));
        for i in 0..5 {
            let ((start, width), (next, _)) = (sectors[i], sectors[(i + 1) % 5]);
            let gap = (next - start).rem_euclid(TAU) - width;
            assert!(gap > 0.4, "petal {i}: {gap}");
        }
    }

    #[test]
    fn window_box_blooms_stand_apart() {
        let window = points(&flower_box());
        assert_eq!(window.len(), 15 * 180);
        let heads: Vec<_> = window
            .as_chunks::<180>()
            .0
            .iter()
            .map(|sprig| {
                let bloom = &sprig[12..];
                let (low, high) = bloom.iter().fold((Vec3::MAX, Vec3::MIN), |(lo, hi), &p| {
                    (lo.min(p), hi.max(p))
                });
                let centre = (low + high) / 2.;
                let radius = bloom
                    .iter()
                    .map(|p| (p.xz() - centre.xz()).length())
                    .fold(0., f32::max);
                (centre.xz(), radius)
            })
            .collect();
        for (i, a) in heads.iter().enumerate() {
            for b in &heads[i + 1..] {
                assert!(a.0.distance(b.0) > a.1 + b.1, "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn boughs_turn_on_the_trunk_without_opening_it() {
        for evergreen in [false, true] {
            let tree = tree(evergreen);
            let joint = trunk(JOINT_T);
            // The trunk ends at the joint and the boughs reach down into it.
            let top = points(&tree.trunk).iter().fold(f32::MIN, |y, p| y.max(p.y));
            assert!((top - joint.y).abs() < 0.1, "{top}");
            let boughs = points(&tree.boughs);
            let sleeve: Vec<_> = boughs.iter().filter(|p| p.y < joint.y - 0.05).collect();
            assert!(!sleeve.is_empty());
            // Leaves stay above the joint, so none sweep through the ground.
            let low = points(&tree.crown).iter().fold(f32::MAX, |y, p| y.min(p.y));
            assert!(low > joint.y, "{low}");
            for lean in leans(Hold::Crown) {
                for &&p in &sleeve {
                    let below = joint + lean * (p - joint);
                    assert!(below.y < joint.y, "{below}");
                }
            }
        }
    }

    #[test]
    fn grass_avoids_paving_houses_and_wet_corners() {
        let mut region = elnath_worldgen::generate(crate::REGION).unwrap().region;
        let side = usize::from(region.side);
        let valley = Valley::new(&region);
        let mask = GrassMask::new(&valley, &region, (side - 1) as f32 * valley.ground.scale());
        region.biome_weights.fill([255, 0, 0, 0]);
        region.water_mm.fill(None);
        for p in region
            .settlement
            .roads
            .iter()
            .chain(&region.settlement.plaza)
        {
            assert_eq!(
                mask.density(&valley, &region, Vec3::from_array(p.centre.metres()).xz()),
                0.
            );
        }
        for house in &valley.houses {
            assert_eq!(
                mask.density(&valley, &region, Vec3::from_array(house.base.metres()).xz()),
                0.
            );
        }
        let verge = Vec2::splat(0.25);
        assert_eq!(mask.density(&valley, &region, verge), 1.);
        region.water_mm[side + 1] = Some(7000);
        assert_eq!(mask.density(&valley, &region, verge), 0.);
    }

    #[test]
    fn grass_mask_matches_brute_force_at_every_town_texel() {
        let region = elnath_worldgen::generate(crate::REGION).unwrap().region;
        let valley = Valley::new(&region);
        assert_eq!(valley.houses.len(), 16);
        let span = (region.side - 1) as f32 * valley.ground.scale();
        let mask = GrassMask::new(&valley, &region, span);
        let mut paving_tests = 0;
        let mut house_tests = 0;
        let mut changed = 0;
        for z in 0..mask.side {
            for x in 0..mask.side {
                let p = (Vec2::new(x as f32, z as f32) + 0.5) * GRASS_CELL_M;
                // Preserve the old short-circuits when counting actual comparisons.
                let blocked = paving_bounds(&region, 0.48)
                    .inspect(|_| paving_tests += 1)
                    .any(|(c, h)| (p - c).abs().cmple(h).all())
                    || valley
                        .house_bounds()
                        .inspect(|_| house_tests += 1)
                        .any(|(c, h)| !(p - c).abs().cmpgt(h + Valley::HOUSE_CLEARANCE_M).any());
                let old = if blocked {
                    0.
                } else {
                    ground_density(&valley, &region, p)
                };
                let on_steps = valley.houses.iter().any(|house| {
                    let offset = p - Vec3::from_array(house.base.metres()).xz();
                    let depth = offset.y - house.size_mm[2] as f32 / 2000.;
                    offset.x.abs() <= 0.775 + GRASS_CELL_M
                        && (-GRASS_CELL_M..=0.89 + GRASS_CELL_M).contains(&depth)
                });
                let expected = if on_steps { 0. } else { old };
                let actual = mask.density(&valley, &region, p);
                assert_eq!(actual.to_bits(), expected.to_bits(), "{p:?}");
                changed += usize::from(actual != old);
            }
        }
        let before = paving_tests + house_tests;
        println!(
            "grass: {paving_tests} paving + {house_tests} house = {before} -> {} tests, {changed} texels cleared",
            mask.tests
        );
        assert_eq!((before, mask.tests), (1_411_862, 7_704));
        assert!(before >= mask.tests + 1_300_000);
        assert!(changed > 0);
    }

    #[test]
    fn grass_bilinear_samples_are_clear_across_cottage_and_forge_doorsteps() {
        let mut doorsteps = 0;
        let mut cottages = 0;
        let mut overlaps = 0;
        for seed in 0..64 {
            let region = elnath_worldgen::generate(elnath_core::RegionId {
                seed,
                ..crate::REGION
            })
            .unwrap()
            .region;
            let valley = Valley::new(&region);
            let span = (region.side - 1) as f32 * valley.ground.scale();
            let mask = GrassMask::new(&valley, &region, span);
            for house in &valley.houses {
                doorsteps += 1;
                cottages += usize::from(house.kind == elnath_core::BuildingKind::Cottage);
                // Union of all four bilinear taps over the continuous tread rectangle.
                let front = Vec3::from_array(house.base.metres()).xz()
                    + Vec2::Y * (house.size_mm[2] as f32 / 2000.);
                let lo = ((front + Vec2::new(-0.775, 0.01)) / GRASS_CELL_M - 0.5).floor();
                let hi = ((front + Vec2::new(0.775, 0.89)) / GRASS_CELL_M - 0.5).ceil();
                let mut was_grassy = false;
                for z in lo.y as usize..=hi.y as usize {
                    for x in lo.x as usize..=hi.x as usize {
                        let p = (Vec2::new(x as f32, z as f32) + 0.5) * GRASS_CELL_M;
                        was_grassy |= !paved(&region, p, 0.48)
                            && valley.clear(p)
                            && ground_density(&valley, &region, p) > 0.;
                        assert_eq!(mask.density(&valley, &region, p), 0., "{seed} {p:?}");
                    }
                }
                overlaps += usize::from(was_grassy);
            }
        }
        println!(
            "grass: {overlaps}/{doorsteps} doorsteps with positive taps -> 0, including {cottages} cottages"
        );
        assert_eq!((doorsteps, cottages), (453, 303));
        assert!(overlaps > 0);
    }

    #[test]
    fn water_uses_wet_elevation_and_skips_dry_cells() {
        let mut region = elnath_worldgen::generate(crate::REGION).unwrap().region;
        region.water_mm.fill(None);
        assert!(water(&region).is_none());
        region.heights_mm.fill(8623);
        region.heights_mm[0] = 7123;
        region.water_mm[0] = Some(8123);
        let mesh = water(&region).unwrap();
        assert_eq!(mesh.count_vertices(), 6);
        let Some(bevy::mesh::VertexAttributeValues::Float32x4(colors)) =
            mesh.attribute(Mesh::ATTRIBUTE_COLOR)
        else {
            panic!("missing depth")
        };
        assert_eq!(colors[0][0], 1.);
        assert!(colors[1..].iter().all(|v| v[0] == -0.5));
        let positions = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .unwrap()
            .as_float3()
            .unwrap();
        assert!(
            positions
                .iter()
                .take(6)
                .all(|p| (p[1] - 8.123).abs() < 0.001)
        );
    }

    /// The three fans of the bracketed log, after the bare log's own vertices.
    fn fans() -> (Vec<Vec3>, Vec<Vec<Vec3>>) {
        let (bare, grown) = (fallen_log(false), fallen_log(true));
        let (bare, grown) = (points(&bare), points(&grown));
        assert_eq!(grown[..bare.len()], bare[..]);
        let added = &grown[bare.len()..];
        assert!(added.len() / 3 <= 96, "{} triangles", added.len() / 3);
        assert_eq!(added.len() % 9, 0);
        let fans = added
            .chunks(added.len() / 3)
            .map(<[Vec3]>::to_vec)
            .collect();
        (bare, fans)
    }

    /// Distance from `p` out of the log, from the facet on its own ray out of
    /// the axis. Negative inside the wood.
    fn clearance(log: &Brush, p: Vec3) -> f32 {
        let (hit, normal) = log.flank(p.x, p.z.atan2(p.y));
        (p - hit).dot(normal)
    }

    /// The two roots of a fan, taken from its closing side triangles.
    fn roots(fan: &[Vec3]) -> [Vec3; 2] {
        let side = &fan[fan.len() - 6..];
        [side[0], side[1]]
    }

    fn bare_brush() -> Brush {
        let mut log = Brush::default();
        log.tier(-Vec3::X, Vec3::X, 0.2, 0.17, 0x724440);
        log
    }

    #[test]
    fn turkeytail_fans_are_rooted_in_the_wood_and_reach_clear_of_it() {
        let log = bare_brush();
        let (bare, fans) = fans();
        assert_eq!(bare.len(), log.positions.len());
        assert_eq!(fans.len(), 3);
        for fan in &fans {
            assert_eq!(fan.len(), 32 * 3);
            let (lo, hi) = fan.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| {
                (lo.min(p.x), hi.max(p.x))
            });
            assert!((0.06..=0.1).contains(&(hi - lo)), "span {}", hi - lo);
            let roots = roots(fan);
            for root in roots {
                let depth = -clearance(&log, root);
                assert!((0.002..=0.006).contains(&depth), "root depth {depth}");
                // No facet of the log comes nearer than the range allows.
                let facets = log.positions.as_chunks::<3>().0;
                let near = facets
                    .iter()
                    .map(|facet| distance(root, facet.map(Vec3::from_array)))
                    .fold(f32::MAX, f32::min);
                assert!((0.002..=0.006).contains(&near), "nearest facet {near}");
            }
            // Every vertex but the roots is free, and so is the shelf between.
            for triangle in fan.as_chunks::<3>().0 {
                for &p in triangle.iter().filter(|p| !roots.contains(p)) {
                    assert!(clearance(&log, p) > 0., "buried rim {p}");
                    assert!(p.y >= 0., "low rim {p}");
                }
                let [a, b, c] = *triangle;
                if !triangle.iter().any(|p| roots.contains(p)) {
                    assert!(clearance(&log, (a + b + c) / 3.) > 0.);
                }
            }
        }
        // Staggered along the flank, with wood showing between them.
        for pair in fans.windows(2) {
            let edge = |fan: &[Vec3], f: fn(f32, f32) -> f32, from: f32| {
                fan.iter().fold(from, |x, p| f(x, p.x))
            };
            assert!(edge(&pair[0], f32::max, f32::MIN) < edge(&pair[1], f32::min, f32::MAX));
            assert!((roots(&pair[0])[0].y - roots(&pair[1])[0].y).abs() > 0.02);
        }
    }

    /// The bare blossom boughs, and what a drey adds to them.
    fn drey_parts() -> (Vec<Vec3>, Vec<Vec3>, Vec<[f32; 4]>) {
        let (bare, grown) = (tree(false).boughs, tree_with(false, true).boughs);
        let Some(bevy::mesh::VertexAttributeValues::Float32x4(colors)) =
            grown.attribute(Mesh::ATTRIBUTE_COLOR)
        else {
            panic!("missing drey colors");
        };
        let (bare, grown) = (points(&bare), points(&grown));
        assert_eq!(grown[..bare.len()], bare[..]);
        let added = grown[bare.len()..].to_vec();
        let colors = colors[colors.len() - added.len()..].to_vec();
        (bare, added, colors)
    }

    #[test]
    fn a_drey_is_a_small_closed_oval_with_three_pale_leaf_ends() {
        let (_, added, colors) = drey_parts();
        let triangles = added.len() / 3;
        let span = added
            .iter()
            .flat_map(|a| added.iter().map(|b| a.distance(*b)))
            .fold(0., f32::max);
        println!("drey: span {span:.3} m, {triangles} triangles");
        assert!((0.28..=0.36).contains(&span), "{span}");
        assert!(triangles <= 120, "{triangles}");

        let [_, r, g, b] = DREY_LEAF_END.to_be_bytes();
        let pale = Color::srgb_u8(r, g, b).to_linear().to_f32_array();
        assert_eq!(colors.iter().filter(|&&c| c == pale).count(), 3 * 4 * 3);
        // Everything else is darker than the leaf ends.
        let luma = |c: [f32; 4]| c[..3].iter().sum::<f32>();
        assert!(
            colors
                .iter()
                .all(|&c| c == pale || luma(c) < luma(pale) / 2.)
        );

        // The oval comes first, then nine four-sided pieces. All face out.
        let faces = added.as_chunks::<3>().0;
        let (oval, pieces) = faces.split_at(48);
        assert_eq!(pieces.len(), 9 * 4);
        for solid in std::iter::once(oval).chain(pieces.chunks(4)) {
            let corners = solid.as_flattened();
            let inside = corners.iter().sum::<Vec3>() / corners.len() as f32;
            for &[a, b, c] in solid {
                let normal = (b - a).cross(c - a);
                assert!(normal.dot((a + b + c) / 3. - inside) > 0., "{a} {b} {c}");
            }
        }
    }

    #[test]
    fn every_twig_and_leaf_end_of_a_drey_enters_its_faceted_oval() {
        let (_, added, _) = drey_parts();
        let faces = added.as_chunks::<3>().0;
        let (oval, pieces) = faces.split_at(48);
        // How far a point lies under the oval's facets. The oval is convex, so
        // this is negative outside it.
        let depth = |p: Vec3| {
            oval.iter()
                .map(|&[a, b, c]| (a - p).dot((b - a).cross(c - a).normalize()))
                .fold(f32::MAX, f32::min)
        };
        // The oval is convex, or `depth` would mean nothing.
        assert!(oval.as_flattened().iter().all(|&p| depth(p) > -1e-6));

        let (mut twigs, mut leaves) = (vec![], vec![]);
        for (i, piece) in pieces.chunks(4).enumerate() {
            let mut corners: Vec<Vec3> = vec![];
            for &p in piece.as_flattened() {
                if !corners.contains(&p) {
                    corners.push(p);
                }
            }
            assert_eq!(corners.len(), 4);
            let deepest = corners.iter().map(|&p| depth(p));
            let outermost = deepest.clone().fold(f32::MAX, f32::min);
            assert!(outermost < -0.005, "piece {i} is buried: {outermost}");
            if i < 6 {
                // A twig is a chord, so its middle is what enters the oval.
                let edges = corners
                    .iter()
                    .flat_map(|a| corners.iter().map(move |b| (*a, *b)));
                let entry = edges
                    .flat_map(|(a, b)| (0..=32).map(move |k| a.lerp(b, k as f32 / 32.)))
                    .map(depth)
                    .fold(f32::MIN, f32::max);
                twigs.push(entry);
            } else {
                // A leaf end is rooted by both corners of its base.
                let mut depths: Vec<_> = deepest.collect();
                depths.sort_by(|a, b| b.total_cmp(a));
                leaves.push(depths[1]);
            }
        }
        println!("drey: twig entry depths {twigs:?} m, leaf base depths {leaves:?} m");
        assert_eq!((twigs.len(), leaves.len()), (6, 3));
        assert!(twigs.iter().all(|&d| d >= 0.001), "{twigs:?}");
        assert!(leaves.iter().all(|&d| d >= 0.002), "{leaves:?}");
    }

    #[test]
    fn a_swaying_drey_stays_on_the_trunk_and_the_bough() {
        let (bare, added, _) = drey_parts();
        let faces = bare.as_chunks::<3>().0;
        // The largest scattered blossom tree stretches any gap the most.
        let site = TreeSite::new(Vec3::new(3., 1., -7.), varied(1.1, 6), false);
        let sway = Sway::new(Hold::Crown, site.pose(), trunk(JOINT_T));
        let mut worst = [0_f32; 2];
        for i in 0..32 {
            let wind = Quat::from_rotation_y(i as f32 * TAU / 32.) * Vec3::X * 9.;
            let pose = sway.pose(wind, i as f32 * 0.37);
            assert_ne!(pose, sway.rest);
            for (worst, support) in worst.iter_mut().zip([DREY_TRUNK, DREY_BOUGH]) {
                let facets: Vec<_> = faces[support]
                    .iter()
                    .map(|face| face.map(|p| pose.transform_point(p)))
                    .collect();
                let gap = added
                    .iter()
                    .map(|&p| pose.transform_point(p))
                    .flat_map(|p| facets.iter().map(move |&face| distance(p, face)))
                    .fold(f32::MAX, f32::min);
                *worst = worst.max(gap);
            }
        }
        // Unsigned distance to the wood's surface: the drey sits about 1 mm
        // inside it, in the same rigid mesh, so this is embed depth, not air.
        println!("drey: worst surface distance at trunk, bough {worst:?} m");
        assert!(worst.iter().all(|&gap| gap <= 0.002), "{worst:?}");
    }

    #[test]
    fn an_eighth_of_scattered_blossom_trees_hold_a_drey() {
        let (mut trees, mut nests) = (0, 0);
        for seed in 0..256 {
            let id = elnath_core::RegionId {
                seed,
                ..crate::REGION
            };
            let region = elnath_worldgen::generate(id).unwrap().region;
            let mut chosen: Vec<_> = scattered_trees(&region)
                .filter(|(_, tree)| !tree.evergreen)
                .map(|(at, _)| (at.0, dreyed(&region, at)))
                .collect();
            trees += chosen.len();
            nests += chosen.iter().filter(|site| site.1).count();
            // The draw does not depend on the order the sites are read in.
            chosen.reverse();
            for (at, drey) in chosen {
                assert_eq!(dreyed(&region, PositionMm(at)), drey);
            }
        }
        let share = nests as f32 / trees as f32;
        println!("drey: {nests} of {trees} scattered blossom trees = {share:.4}");
        assert!(trees > 1_000 && (0.11..=0.14).contains(&share), "{share}");
    }

    /// What `plant` spawns for a region: the poses that carry drey boughs, and
    /// the counts of entities, paints and meshes.
    fn planted_dreys(region: &Region) -> (Vec<[u32; 3]>, [usize; 3]) {
        let mut world = World::new();
        let mut meshes = Assets::<Mesh>::default();
        let mut paints = Assets::<Paint>::default();
        let valley = Valley::new(region);
        plant(
            &mut world.commands(),
            &mut meshes,
            &mut paints,
            &valley,
            region,
        );
        world.flush();
        let nested = points(&tree_with(false, true).boughs);
        let mut query = world.query::<(&Mesh3d, &Transform)>();
        let mut dreys = vec![];
        let mut shared = vec![];
        let mut entities = 0;
        for (mesh, pose) in query.iter(&world) {
            entities += 1;
            if points(meshes.get(&mesh.0).unwrap()) == nested {
                dreys.push(pose.translation.to_array().map(f32::to_bits));
                shared.push(mesh.0.id());
            }
        }
        shared.sort();
        shared.dedup();
        assert!(shared.len() <= 1);
        dreys.sort();
        (dreys, [entities, paints.len(), meshes.len()])
    }

    #[test]
    fn dreys_are_planted_only_on_chosen_scattered_blossom_trees() {
        let (mut region, expected) = (0..64)
            .find_map(|seed| {
                let id = elnath_core::RegionId {
                    seed,
                    ..crate::REGION
                };
                let region = elnath_worldgen::generate(id).unwrap().region;
                let mut expected: Vec<_> = scattered_trees(&region)
                    .filter(|(at, tree)| !tree.evergreen && dreyed(&region, *at))
                    .map(|(_, tree)| tree.at.to_array().map(f32::to_bits))
                    .collect();
                expected.sort();
                let verged = verge_trees(&region).count() > 0;
                (verged && !expected.is_empty()).then_some((region, expected))
            })
            .expect("a region with a drey and street trees");
        let (dreys, [entities, paints, meshes]) = planted_dreys(&region);
        // Scattered sites only, so no fir and no street tree carries one.
        assert_eq!(dreys, expected);

        // Replanting, also with the zones read backwards, stands the same ones.
        region.scatter.reverse();
        assert_eq!(planted_dreys(&region), (dreys, [entities, paints, meshes]));

        // Three entities a tree, as without dreys. With the chosen trees gone,
        // the same paints and one mesh fewer, or two if froth went with them.
        let froth = region.scatter.iter().any(|zone| {
            zone.biome == Biome::Grass
                && zone.foliage_sites.iter().enumerate().any(|(i, &site)| {
                    i % 5 != 0 && Sward::new(&region, site).tall && frothed(&region, site)
                })
        });
        let trees = tree_sites(&region).len();
        let grass_sites: usize = region
            .scatter
            .iter_mut()
            .filter(|zone| zone.biome == Biome::Grass)
            .map(|zone| std::mem::take(&mut zone.foliage_sites).len())
            .sum();
        let gone = trees - tree_sites(&region).len();
        let (none, fewer) = planted_dreys(&region);
        assert!(none.is_empty());
        // Each removed site was a tree of three parts or one tuft.
        assert_eq!(entities - fewer[0], grass_sites + 2 * gone);
        assert_eq!(fewer[1..], [paints, meshes - 1 - usize::from(froth)]);
    }

    /// Distance from a point to a triangle.
    fn distance(p: Vec3, [a, b, c]: [Vec3; 3]) -> f32 {
        let normal = (b - a).cross(c - a).normalize();
        let flat = p - normal * (p - a).dot(normal);
        let edges = [(a, b), (b, c), (c, a)];
        if edges
            .iter()
            .all(|&(u, v)| (v - u).cross(flat - u).dot(normal) >= 0.)
        {
            return p.distance(flat);
        }
        edges
            .iter()
            .map(|&(u, v)| {
                let t = ((p - u).dot(v - u) / (v - u).length_squared()).clamp(0., 1.);
                p.distance(u.lerp(v, t))
            })
            .fold(f32::MAX, f32::min)
    }

    #[test]
    fn turkeytail_bands_run_outwards_from_the_root() {
        let mesh = fallen_log(true);
        let Some(bevy::mesh::VertexAttributeValues::Float32x4(colors)) =
            mesh.attribute(Mesh::ATTRIBUTE_COLOR)
        else {
            panic!("missing colors")
        };
        let bare = fallen_log(false).count_vertices();
        let normals = mesh.attribute(Mesh::ATTRIBUTE_NORMAL).unwrap();
        let normals = &normals.as_float3().unwrap()[bare..];
        let luma = |c: &[f32; 4]| c[0] + c[1] + c[2];
        for (fan, (colors, normals)) in fans()
            .1
            .iter()
            .zip(colors[bare..].chunks(96).zip(normals.chunks(96)))
        {
            let root = roots(fan)[0];
            let (mut tops, mut unders) = (vec![], vec![]);
            for ((triangle, color), normal) in fan
                .as_chunks::<3>()
                .0
                .iter()
                .zip(colors.iter().step_by(3))
                .zip(normals.iter().step_by(3))
            {
                if normal[1] > 0.5 {
                    let out = triangle.iter().map(|p| p.distance(root)).sum::<f32>();
                    tops.push((out, luma(color)));
                } else {
                    unders.push(luma(color));
                }
            }
            assert_eq!([tops.len(), unders.len()], [25, 7]);
            tops.sort_by(|a, b| a.0.total_cmp(&b.0));
            // Three colours, lighter outwards, the underside darkest of all.
            assert!(tops.windows(2).all(|w| w[0].1 <= w[1].1), "{tops:?}");
            let mut bands: Vec<_> = tops.iter().map(|t| t.1).collect();
            bands.dedup();
            assert_eq!(bands.len(), 3);
            assert!(unders.iter().all(|&under| under < bands[0]));
        }
    }

    #[test]
    fn turkeytail_rims_clear_the_terrain_as_planted() {
        let (bare, fans) = fans();
        assert!(!bare.is_empty());
        let (mut logs, mut least) = (0, f32::MAX);
        for seed in 0..24 {
            let id = elnath_core::RegionId {
                seed,
                ..crate::REGION
            };
            let region = elnath_worldgen::generate(id).unwrap().region;
            let valley = Valley::new(&region);
            for zone in &region.scatter {
                if zone.prop != "fallen_log" {
                    continue;
                }
                assert_eq!(zone.biome, Biome::Grass);
                for &site in &zone.prop_sites {
                    if !turkeytail(&region, site) {
                        continue;
                    }
                    logs += 1;
                    let at = Vec3::from_array(site.metres()) + Vec3::Y * 0.15;
                    let turned = Quat::from_rotation_y(yaw(Vec3::from_array(site.metres())));
                    for &p in fans.iter().flatten() {
                        let p = at + turned * p;
                        least = least.min(p.y - valley.point(p.xz()).y);
                    }
                }
            }
        }
        println!("turkeytail: {logs} logs, least height over terrain {least:.3} m");
        assert!(logs > 50 && least >= 0., "{logs} {least}");
    }

    /// Fallen logs that `plant` spawns: world millimetres and mesh.
    fn planted_logs(
        region: &Region,
        meshes: &mut Assets<Mesh>,
    ) -> (Vec<([u32; 3], bool)>, usize, usize) {
        let mut world = World::new();
        let mut paints = Assets::<Paint>::default();
        let valley = Valley::new(region);
        plant(&mut world.commands(), meshes, &mut paints, &valley, region);
        world.flush();
        let [bare, grown] = [false, true].map(|kind| points(&fallen_log(kind)));
        let mut logs = vec![];
        let mut shared = vec![];
        let mut query = world.query::<(&Mesh3d, &Transform, &MeshMaterial3d<Paint>)>();
        for (mesh, pose, _) in query.iter(&world) {
            let shape = points(meshes.get(&mesh.0).unwrap());
            if shape == bare || shape == grown {
                logs.push((
                    pose.translation.to_array().map(f32::to_bits),
                    shape == grown,
                ));
                if shape == grown {
                    shared.push(mesh.0.id());
                }
            }
        }
        shared.sort();
        shared.dedup();
        assert!(shared.len() <= 1);
        let entities = query.iter(&world).count();
        (logs, entities, paints.len())
    }

    #[test]
    fn a_quarter_of_meadow_logs_grow_turkeytails_the_same_on_every_visit() {
        let (mut sites, mut grown) = (0, 0);
        for seed in 0..64 {
            let id = elnath_core::RegionId {
                seed,
                ..crate::REGION
            };
            let mut region = elnath_worldgen::generate(id).unwrap().region;
            let chosen = |region: &Region| {
                let mut chosen: Vec<_> = region
                    .scatter
                    .iter()
                    .filter(|zone| zone.prop == "fallen_log")
                    .flat_map(|zone| &zone.prop_sites)
                    .map(|&site| (site.0, turkeytail(region, site)))
                    .collect();
                chosen.sort();
                chosen
            };
            let first = chosen(&region);
            sites += first.len();
            grown += first.iter().filter(|site| site.1).count();
            // Neither arrival order nor a second reading changes the draw.
            for zone in &mut region.scatter {
                zone.prop_sites.reverse();
            }
            region.scatter.reverse();
            assert_eq!(chosen(&region), first, "seed {seed}");
        }
        let share = grown as f32 / sites as f32;
        println!("turkeytail: {grown} of {sites} logs = {share:.3}");
        assert!(sites > 1_000 && (0.22..=0.28).contains(&share), "{share}");
    }

    #[test]
    fn turkeytail_planting_adds_no_entity_or_material() {
        let mut region = elnath_worldgen::generate(crate::REGION).unwrap().region;
        let mut meshes = Assets::<Mesh>::default();
        let (first, entities, paints) = planted_logs(&region, &mut meshes);
        assert!(first.iter().any(|log| log.1) && first.iter().any(|log| !log.1));
        // A replant in reverse order stands the same logs.
        for zone in &mut region.scatter {
            if zone.prop == "fallen_log" {
                zone.prop_sites.reverse();
            }
        }
        let (mut again, ..) = planted_logs(&region, &mut meshes);
        let mut first_sorted = first.clone();
        first_sorted.sort();
        again.sort();
        assert_eq!(again, first_sorted);
        // One entity per site, and the paints of a region without any log.
        let logs: usize = region
            .scatter
            .iter()
            .filter(|zone| zone.prop == "fallen_log")
            .map(|zone| zone.prop_sites.len())
            .sum();
        assert_eq!(first.len(), logs);
        for zone in &mut region.scatter {
            if zone.prop == "fallen_log" {
                zone.prop_sites.clear();
            }
        }
        let (none, fewer, same) = planted_logs(&region, &mut meshes);
        assert!(none.is_empty());
        assert_eq!([entities - fewer, paints], [logs, same]);
    }

    /// The lobes of the frothed tuft, ten triangles each, as planted at `scale`.
    fn lobes(lean: Quat, scale: Vec3) -> (Vec<Vec<[Vec3; 3]>>, Vec<[Vec3; 3]>) {
        let posed = |p: &Vec3| lean * (*p * scale);
        let mesh: Vec<Vec3> = points(&frothed_tuft(GRASS)).iter().map(posed).collect();
        let bare = tuft(GRASS).count_vertices();
        let lobes = mesh[bare..]
            .as_chunks::<30>()
            .0
            .iter()
            .map(|lobe| lobe.as_chunks::<3>().0.to_vec())
            .collect();
        // The host blade alone, rebuilt from the same three points.
        let [foot, knee, tip] = blade(FROTH_BLADE);
        let edge = blade_edge(FROTH_BLADE);
        let (a, b) = (knee - edge * 0.61, knee + edge * 0.61);
        let host = [
            [foot - edge, foot + edge, a],
            [a, foot + edge, b],
            [a, b, tip],
        ];
        // Those three triangles stand in the planted mesh.
        for face in host {
            let face = face.map(|p| posed(&p));
            assert!(mesh[..bare].as_chunks::<3>().0.contains(&face));
        }
        (lobes, host.map(|face| face.map(|p| posed(&p))).to_vec())
    }

    fn middle(lobe: &[[Vec3; 3]]) -> Vec3 {
        lobe.iter().flatten().sum::<Vec3>() / (3 * lobe.len()) as f32
    }

    /// Radius of the largest ball about a lobe's middle that stays inside it.
    fn inner(lobe: &[[Vec3; 3]]) -> f32 {
        let centre = middle(lobe);
        lobe.iter()
            .map(|&[a, b, c]| (b - a).cross(c - a).normalize().dot(a - centre))
            .fold(f32::MAX, f32::min)
    }

    #[test]
    fn froth_adds_three_pale_outward_lobes_to_a_bare_blade() {
        assert_ne!(FROTH_BLADE % 7, 0, "the host carries no flower");
        let (bare, froth) = (tuft(GRASS), frothed_tuft(GRASS));
        let added = (froth.count_vertices() - bare.count_vertices()) / 3;
        println!("froth: {added} triangles added");
        assert_eq!(added, 30);
        assert!(added <= 36);
        assert_eq!(points(&froth)[..bare.count_vertices()], points(&bare));
        let Some(bevy::mesh::VertexAttributeValues::Float32x4(colors)) =
            froth.attribute(Mesh::ATTRIBUTE_COLOR)
        else {
            panic!("missing colors")
        };
        let pearl = FROTH.map(|rgb| {
            let [_, r, g, b] = rgb.to_be_bytes();
            Color::srgb_u8(r, g, b).to_linear().to_f32_array()
        });
        for (colors, pearl) in colors[bare.count_vertices()..].chunks(30).zip(pearl) {
            assert!(colors.iter().all(|&c| c == pearl), "{colors:?}");
            // Pale and nearly grey.
            let [r, g, b, _] = pearl;
            assert!(r.min(g).min(b) > 0.4 && r.max(g).max(b) - r.min(g).min(b) < 0.1);
        }
        let normals = froth.attribute(Mesh::ATTRIBUTE_NORMAL).unwrap();
        let normals = &normals.as_float3().unwrap()[bare.count_vertices()..];
        let (lobes, _) = lobes(Quat::IDENTITY, Vec3::ONE);
        assert_eq!(lobes.len(), 3);
        for (lobe, normals) in lobes.iter().zip(normals.chunks(30)) {
            let centre = middle(lobe);
            for (face, normal) in lobe.iter().zip(normals.iter().step_by(3)) {
                let out = face.iter().sum::<Vec3>() / 3. - centre;
                assert!(Vec3::from_array(*normal).dot(out) > 0.);
            }
            // Closed: every edge runs once each way.
            let edges: Vec<_> = lobe
                .iter()
                .flat_map(|&[a, b, c]| [(a, b), (b, c), (c, a)])
                .collect();
            let near = |p: Vec3, q: Vec3| p.distance(q) < 1e-6;
            for &(a, b) in &edges {
                let back = edges.iter().filter(|e| near(e.0, b) && near(e.1, a));
                assert_eq!(back.count(), 1);
            }
        }
    }

    #[test]
    fn froth_lobes_stay_joined_and_on_their_blade_through_full_leans() {
        let (mut worst_gap, mut least_overlap, mut samples) = (0_f32, f32::MAX, 0);
        // Unscaled, and the narrowest and widest tall tufts `plant` can stand.
        for scale in [
            Vec3::ONE,
            Vec3::new(0.85, TALL_LIFT * 0.92, 0.85),
            Vec3::new(1.21, TALL_LIFT * 1.08, 1.21),
        ] {
            let mut swayed = 0;
            for lean in leans(Hold::Tuft) {
                swayed += 1;
                let (lobes, host) = lobes(lean, scale);
                for lobe in &lobes {
                    let to_blade = host
                        .iter()
                        .map(|&face| distance(middle(lobe), face))
                        .fold(f32::MAX, f32::min);
                    worst_gap = worst_gap.max(to_blade - inner(lobe));
                }
                // The first lobe sits at the knee; the other two overlap it.
                let [a, b] = blade_knee(lean, scale);
                assert!(distance(middle(&lobes[0]), [a, b, host[2][2]]) <= 0.001);
                assert!(middle(&lobes[0]).distance(a.midpoint(b)) <= 0.001);
                for other in &lobes[1..] {
                    let apart = middle(other).distance(middle(&lobes[0]));
                    least_overlap = least_overlap.min(inner(other) + inner(&lobes[0]) - apart);
                }
            }
            assert_eq!(swayed, 32);
            samples += swayed;
        }
        println!(
            "froth: worst blade gap {:.6} m, least lobe overlap {least_overlap:.4} m over {samples} poses",
            worst_gap.max(0.)
        );
        assert!(worst_gap <= 0.001, "{worst_gap}");
        assert!(least_overlap > 0., "{least_overlap}");
    }

    /// The two knee corners of the host blade, as planted.
    fn blade_knee(lean: Quat, scale: Vec3) -> [Vec3; 2] {
        let [_, knee, _] = blade(FROTH_BLADE);
        let edge = blade_edge(FROTH_BLADE) * 0.61;
        [knee - edge, knee + edge].map(|p| lean * (p * scale))
    }

    /// What `plant` spawns for a region: tuft poses that carry froth, and the
    /// counts of entities, paints and meshes.
    fn planted_froth(region: &Region) -> (Vec<[u32; 3]>, [usize; 3]) {
        let mut world = World::new();
        let mut meshes = Assets::<Mesh>::default();
        let mut paints = Assets::<Paint>::default();
        let valley = Valley::new(region);
        plant(
            &mut world.commands(),
            &mut meshes,
            &mut paints,
            &valley,
            region,
        );
        world.flush();
        let shape = points(&frothed_tuft(GRASS));
        let mut query = world.query::<(&Mesh3d, &Transform)>();
        let (mut froth, mut shared, mut entities) = (vec![], vec![], 0);
        for (mesh, pose) in query.iter(&world) {
            entities += 1;
            if points(meshes.get(&mesh.0).unwrap()) == shape {
                froth.push(pose.translation.to_array().map(f32::to_bits));
                shared.push(mesh.0.id());
            }
        }
        shared.sort();
        shared.dedup();
        assert!(shared.len() <= 1);
        froth.sort();
        (froth, [entities, paints.len(), meshes.len()])
    }

    /// Tall meadow sites of a region, as `plant` draws them.
    fn tall_sites(region: &Region) -> impl Iterator<Item = PositionMm> {
        region
            .scatter
            .iter()
            .filter(|zone| zone.biome == Biome::Grass)
            .flat_map(|zone| zone.foliage_sites.iter().enumerate())
            .filter(|&(i, &site)| i % 5 != 0 && Sward::new(region, site).tall)
            .map(|(_, &site)| site)
    }

    #[test]
    fn a_sixteenth_of_tall_tufts_carry_froth_whatever_the_order_read() {
        let (mut tall, mut chosen) = (0, 0);
        for seed in 0..256 {
            let id = elnath_core::RegionId {
                seed,
                ..crate::REGION
            };
            let region = elnath_worldgen::generate(id).unwrap().region;
            let mut draws: Vec<_> = tall_sites(&region)
                .map(|site| (site.0, frothed(&region, site)))
                .collect();
            tall += draws.len();
            chosen += draws.iter().filter(|site| site.1).count();
            draws.reverse();
            for (at, froth) in draws {
                assert_eq!(frothed(&region, PositionMm(at)), froth);
            }
        }
        let share = chosen as f32 / tall as f32;
        println!("froth: {chosen} of {tall} tall tufts = {share:.4}");
        assert!(tall > 3_000 && (0.05..=0.075).contains(&share), "{share}");
    }

    #[test]
    fn froth_stands_only_on_chosen_tall_tufts_with_no_new_entity_or_material() {
        let (mut planted, mut bare_regions) = (0, 0);
        for seed in 0..24 {
            let id = elnath_core::RegionId {
                seed,
                ..crate::REGION
            };
            let mut region = elnath_worldgen::generate(id).unwrap().region;
            // Cropped, sage and verge tufts are not in this list.
            let mut expected: Vec<_> = tall_sites(&region)
                .filter(|&site| frothed(&region, site))
                .map(|site| site.metres().map(f32::to_bits))
                .collect();
            expected.sort();
            let (froth, counts) = planted_froth(&region);
            assert_eq!(froth, expected, "seed {seed}");
            planted += froth.len();
            // A replant read backwards stands the same ones.
            region.scatter.reverse();
            assert_eq!(planted_froth(&region), (froth.clone(), counts));
            // One entity a site, as before froth.
            let sites: usize = region
                .scatter
                .iter()
                .filter(|zone| zone.biome != Biome::Snow)
                .map(|zone| {
                    let kept = |i: &usize| zone.biome != Biome::Grass || !i.is_multiple_of(5);
                    (0..zone.foliage_sites.len()).filter(kept).count()
                })
                .sum();
            let verge = verge(&Valley::new(&region), &region).len();
            let others: usize = region
                .scatter
                .iter()
                .map(|zone| zone.prop_sites.len())
                .sum();
            let water = usize::from(water(&region).is_some());
            assert_eq!(
                counts[0],
                water + 3 * tree_sites(&region).len() + sites + others + verge,
                "seed {seed}"
            );
            // Without tall grass no froth mesh is baked.
            for zone in &mut region.scatter {
                if zone.biome == Biome::Grass {
                    zone.foliage_sites.clear();
                }
            }
            let (none, fewer) = planted_froth(&region);
            assert!(none.is_empty());
            assert_eq!(fewer[1], counts[1]);
            bare_regions += usize::from(froth.is_empty());
        }
        println!("froth: {planted} frothed tufts in 24 regions, {bare_regions} without any");
        assert!(planted > 0);
    }
}
