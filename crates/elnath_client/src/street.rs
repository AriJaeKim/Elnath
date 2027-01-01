//! Street furniture for a generated settlement: lamps, banners and planters.
//! Props are scenery. They have no collision and never reach the simulation.
use crate::{
    Valley,
    atmosphere::lamp_sites,
    facade::{
        CURTAINS, Finish, IRON, Kit, Part, STONES, TRIM, batch, cuboid, extrude, fan, lathe,
        two_storeys,
    },
    garden::{Brush, paved, posy, verge},
    sway::{Hold, Sway},
};
use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};
use elnath_core::Region;
use std::{
    collections::BTreeSet,
    f32::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU},
};

/// Parabolic road crown rise at the carriageway centreline, in metres.
pub(crate) const CROWN_CAMBER_M: f32 = 0.025;
/// Longitudinal distance over which the street crown eases to zero at road ends and crossings.
pub(crate) const CROWN_TAPER_M: f32 = 0.8;
/// Width of each dressed stone curbstone rail framing the carriageway.
pub(crate) const CURB_WIDTH_M: f32 = 0.16;
/// Curbstone height above the carriageway gutter line, in metres.
pub(crate) const CURB_HEIGHT_M: f32 = 0.045;
/// Below-grade grounding depth for curbstones so slopes never open a gap beneath them.
pub(crate) const CURB_SKIRT_M: f32 = 0.06;
const CROWN_SEGMENTS: usize = 16;
/// Mesh stations per taper length. With `CROWN_SEGMENTS`, the flat triangles
/// stay within 0.3 mm of `crown_offset_m`, which places feet on the road.
const TAPER_STEPS: usize = 10;

/// Longitudinal envelope in `[0, 1]` that eases a street crown to `0` at both ends
/// and across every intersecting road or plaza span in `flat_spans`.
fn crown_envelope(along_m: f32, half_len: f32, flat_spans: &[[f32; 2]]) -> f32 {
    let mut clearance = (half_len - along_m.abs()).max(0.);
    for &[lo, hi] in flat_spans {
        if along_m >= lo && along_m <= hi {
            return 0.;
        }
        let gap = if along_m < lo {
            lo - along_m
        } else {
            along_m - hi
        };
        clearance = clearance.min(gap);
    }
    let t = (clearance / CROWN_TAPER_M).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// Presentation-only parabolic crown height at `local_xz` (relative to road centre).
/// Returns `0` at the gutter edges, road ends and across `flat_spans`.
pub(crate) fn crown_offset_m(size: Vec2, local_xz: Vec2, flat_spans: &[[f32; 2]]) -> f32 {
    let turned = size.x > size.y;
    let (across, along, half_w, half_l) = if turned {
        (local_xz.y, local_xz.x, size.y / 2., size.x / 2.)
    } else {
        (local_xz.x, local_xz.y, size.x / 2., size.y / 2.)
    };
    if half_w <= 1e-4 || half_l <= 1e-4 || across.abs() > half_w || along.abs() > half_l {
        return 0.;
    }
    let u = (across / half_w).clamp(-1., 1.);
    CROWN_CAMBER_M * (1. - u * u) * crown_envelope(along, half_l, flat_spans)
}

/// Sorted cross-section positions along the street: every taper subdivided, and
/// the peak of each open stretch, where the envelope from its two ends meets.
fn crown_stations(half_len: f32, flat_spans: &[[f32; 2]]) -> Vec<f32> {
    let mut spans = flat_spans.to_vec();
    spans.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut stations = vec![-half_len, half_len];
    let mut start = -half_len;
    // The road end closes the last open stretch.
    for [lo, hi] in spans.into_iter().chain([[half_len; 2]]) {
        let end = lo.min(half_len);
        if end >= start {
            let mid = (start + end) / 2.;
            stations.extend([start, mid, end]);
            for i in 1..=TAPER_STEPS {
                let d = CROWN_TAPER_M * i as f32 / TAPER_STEPS as f32;
                if d < mid - start {
                    stations.extend([start + d, end - d]);
                }
            }
        }
        start = start.max(hi);
    }
    stations.sort_by(f32::total_cmp);
    stations.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
    stations
}

/// Builds a crowned cobblestone carriageway mesh with metre-scale UVs, analytic
/// normals, and orthogonal tangents. Smoothly flattens across `flat_spans`.
pub(crate) fn crowned_road(size: Vec2, flat_spans: &[[f32; 2]]) -> Mesh {
    let turned = size.x > size.y;
    let (half_w, half_l) = if turned {
        (size.y / 2., size.x / 2.)
    } else {
        (size.x / 2., size.y / 2.)
    };
    let stations = crown_stations(half_l, flat_spans);

    let cols = CROWN_SEGMENTS + 1;
    let rows = stations.len();
    let mut positions = Vec::with_capacity(cols * rows);
    let mut normals = Vec::with_capacity(cols * rows);
    let mut uvs = Vec::with_capacity(cols * rows);
    let mut tangents = Vec::with_capacity(cols * rows);

    for &along in &stations {
        let env = crown_envelope(along, half_l, flat_spans);
        let step = 1e-3_f32;
        let a0 = (along - step).max(-half_l);
        let a1 = (along + step).min(half_l);
        let denv = if a1 > a0 {
            (crown_envelope(a1, half_l, flat_spans) - crown_envelope(a0, half_l, flat_spans))
                / (a1 - a0)
        } else {
            0.
        };
        for ix in 0..cols {
            let u = -1. + 2. * ix as f32 / CROWN_SEGMENTS as f32;
            let across = u * half_w;
            let profile = 1. - u * u;
            let y = CROWN_CAMBER_M * profile * env;
            let dh_d_across = -2. * CROWN_CAMBER_M * (u / half_w.max(1e-4)) * env;
            let dh_d_along = CROWN_CAMBER_M * profile * denv;
            let (pos, normal, tangent) = if turned {
                let n = Vec3::new(-dh_d_along, 1., -dh_d_across).normalize();
                let t = Vec3::new(0., dh_d_across, 1.)
                    .reject_from_normalized(n)
                    .normalize();
                ([along, y, across], n.to_array(), t.extend(-1.).to_array())
            } else {
                let n = Vec3::new(-dh_d_across, 1., -dh_d_along).normalize();
                let t = Vec3::new(1., dh_d_across, 0.)
                    .reject_from_normalized(n)
                    .normalize();
                ([across, y, along], n.to_array(), t.extend(1.).to_array())
            };
            positions.push(pos);
            normals.push(normal);
            uvs.push([across, along]);
            tangents.push(tangent);
        }
    }

    let mut indices = Vec::with_capacity(CROWN_SEGMENTS * rows.saturating_sub(1) * 6);
    for row in 0..rows.saturating_sub(1) {
        for col in 0..CROWN_SEGMENTS {
            let a = (row * cols + col) as u32;
            let b = a + 1;
            let c = a + cols as u32;
            let d = c + 1;
            if turned {
                indices.extend([a, b, c, c, b, d]);
            } else {
                indices.extend([a, c, b, b, c, d]);
            }
        }
    }

    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
    .with_inserted_attribute(Mesh::ATTRIBUTE_TANGENT, tangents)
    .with_inserted_indices(Indices::U32(indices))
}

/// Subtracts a set of 1D intervals `cuts` from `range`, returning sorted non-empty spans.
pub(crate) fn subtract_spans(range: [f32; 2], cuts: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let mut spans = vec![range];
    for &[c_lo, c_hi] in cuts {
        if c_hi <= c_lo {
            continue;
        }
        let mut next = Vec::with_capacity(spans.len() + 1);
        for [lo, hi] in spans {
            if c_hi <= lo || c_lo >= hi {
                next.push([lo, hi]);
            } else {
                if c_lo > lo {
                    next.push([lo, c_lo]);
                }
                if c_hi < hi {
                    next.push([c_hi, hi]);
                }
            }
        }
        spans = next;
    }
    spans.retain(|&[lo, hi]| hi - lo >= 0.08);
    spans
}

/// Appends watertight bevelled dressed-stone curbstones along the uninterrupted edges
/// of a road or plaza, cleanly stopping at every intersecting street or plaza mouth.
/// Returns each emitted curb span's top-surface `(centre, size_xz)` so `Paving` keeps
/// character soles and foot shadows flush with the raised stone top.
pub(crate) fn append_curb_runs(
    brush: &mut Brush,
    centre: Vec3,
    size: Vec2,
    cut_rects: &[Rect],
    plaza: bool,
) -> Vec<(Vec3, Vec2)> {
    const BEVEL_M: f32 = 0.022;
    const MARGIN_M: f32 = 0.015;
    let profile = [
        Vec2::new(0., -CURB_SKIRT_M),
        Vec2::new(CURB_WIDTH_M, -CURB_SKIRT_M),
        Vec2::new(CURB_WIDTH_M, CURB_HEIGHT_M),
        Vec2::new(BEVEL_M, CURB_HEIGHT_M),
        Vec2::new(0., CURB_HEIGHT_M - BEVEL_M),
    ];
    let caps = fan(profile.len());
    let half = size / 2.;
    let turned = size.x > size.y;
    let mut slabs = Vec::new();

    let emit_x_edge = |brush: &mut Brush, slabs: &mut Vec<(Vec3, Vec2)>, side: f32| {
        let edge_x = centre.x + side * (half.x - CURB_WIDTH_M);
        let strip_min_x = edge_x.min(edge_x + side * CURB_WIDTH_M) - MARGIN_M;
        let strip_max_x = edge_x.max(edge_x + side * CURB_WIDTH_M) + MARGIN_M;
        let cuts: Vec<[f32; 2]> = cut_rects
            .iter()
            .filter(|r| r.max.x > strip_min_x && r.min.x < strip_max_x)
            .map(|r| [r.min.y - centre.z - MARGIN_M, r.max.y - centre.z + MARGIN_M])
            .collect();
        let spans = subtract_spans([-half.y, half.y], &cuts);
        let rot = if side > 0. {
            Quat::IDENTITY
        } else {
            Quat::from_rotation_y(PI)
        };
        let pose = Transform::from_xyz(edge_x, centre.y, centre.z).with_rotation(rot);
        let slab_x = edge_x + side * CURB_WIDTH_M * 0.5;
        for [z0, z1] in spans {
            let z_range = if side > 0. { [z0, z1] } else { [-z1, -z0] };
            extrude(brush, &profile, &caps, z_range, pose, |_| STONES[1]);
            slabs.push((
                Vec3::new(slab_x, centre.y + CURB_HEIGHT_M, centre.z + (z0 + z1) * 0.5),
                Vec2::new(CURB_WIDTH_M, z1 - z0),
            ));
        }
    };

    let emit_z_edge =
        |brush: &mut Brush, slabs: &mut Vec<(Vec3, Vec2)>, side: f32, end_trim: f32| {
            let edge_z = centre.z + side * (half.y - CURB_WIDTH_M);
            let strip_min_z = edge_z.min(edge_z + side * CURB_WIDTH_M) - MARGIN_M;
            let strip_max_z = edge_z.max(edge_z + side * CURB_WIDTH_M) + MARGIN_M;
            let cuts: Vec<[f32; 2]> = cut_rects
                .iter()
                .filter(|r| r.max.y > strip_min_z && r.min.y < strip_max_z)
                .map(|r| [r.min.x - centre.x - MARGIN_M, r.max.x - centre.x + MARGIN_M])
                .collect();
            let span_half = (half.x - end_trim).max(0.);
            let spans = subtract_spans([-span_half, span_half], &cuts);
            let rot = Quat::from_rotation_y(-side * FRAC_PI_2);
            let pose = Transform::from_xyz(centre.x, centre.y, edge_z).with_rotation(rot);
            let slab_z = edge_z + side * CURB_WIDTH_M * 0.5;
            for [x0, x1] in spans {
                let z_range = if side > 0. { [-x1, -x0] } else { [x0, x1] };
                extrude(brush, &profile, &caps, z_range, pose, |_| STONES[1]);
                slabs.push((
                    Vec3::new(centre.x + (x0 + x1) * 0.5, centre.y + CURB_HEIGHT_M, slab_z),
                    Vec2::new(x1 - x0, CURB_WIDTH_M),
                ));
            }
        };

    if plaza {
        emit_x_edge(brush, &mut slabs, -1.);
        emit_x_edge(brush, &mut slabs, 1.);
        // Trim Z-edge runs by CURB_WIDTH_M at both ends so they butt cleanly against the
        // X-edge runs without overlapping 0.16 m corner squares or crossing bevels.
        emit_z_edge(brush, &mut slabs, -1., CURB_WIDTH_M);
        emit_z_edge(brush, &mut slabs, 1., CURB_WIDTH_M);
    } else if turned {
        emit_z_edge(brush, &mut slabs, -1., 0.);
        emit_z_edge(brush, &mut slabs, 1., 0.);
    } else {
        emit_x_edge(brush, &mut slabs, -1.);
        emit_x_edge(brush, &mut slabs, 1.);
    }
    slabs
}

/// Extrudes a watertight wrought-iron scroll ribbon of width `2 * half_thickness`
/// along a smooth 2D polyline `curve` in XY across `z_range`.
pub(crate) fn iron_scroll(
    brush: &mut Brush,
    curve: &[Vec2],
    half_thickness: f32,
    z_range: [f32; 2],
    pose: Transform,
    rgb: u32,
) {
    debug_assert!(curve.len() >= 2);
    let n = curve.len();
    let mut upper = Vec::with_capacity(n);
    let mut lower = Vec::with_capacity(n);
    for i in 0..n {
        let dir = if i == 0 {
            (curve[1] - curve[0]).normalize()
        } else if i + 1 == n {
            (curve[i] - curve[i - 1]).normalize()
        } else {
            let a = (curve[i] - curve[i - 1]).normalize();
            let b = (curve[i + 1] - curve[i]).normalize();
            let sum = a + b;
            if sum.length_squared() > 1e-6 {
                sum.normalize()
            } else {
                a
            }
        };
        let perp = dir.perp() * half_thickness;
        upper.push(curve[i] + perp);
        lower.push(curve[i] - perp);
    }
    let outline: Vec<Vec2> = upper.iter().rev().chain(&lower).copied().collect();
    let caps: Vec<[usize; 3]> = (0..n - 1)
        .flat_map(|i| [[n + i, n + i + 1, n - 2 - i], [n + i, n - 2 - i, n - 1 - i]])
        .collect();
    extrude(brush, &outline, &caps, z_range, pose, |_| rgb);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PropKind {
    Lamp,
    Banner,
    /// The pair of planters on either side of one door's steps.
    Planter,
}

/// `at` is the ground under a lamp, or the foot of the wall behind a banner or
/// a door. `yaw` turns +Z to face away from that wall.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Prop {
    pub kind: PropKind,
    pub at: Vec3,
    pub yaw: f32,
}

impl Prop {
    pub(crate) fn pose(&self) -> Transform {
        Transform::from_translation(self.at).with_rotation(Quat::from_rotation_y(self.yaw))
    }

    /// Banners turn about their bracket arm. The distance from the wall never
    /// changes and the hem only rises.
    pub(crate) fn sway(&self) -> Option<Sway> {
        (self.kind == PropKind::Banner)
            .then(|| Sway::new(Hold::Banner, self.pose(), Vec3::Y * BRACKET_M))
    }
}

/// Most house and prop entities in camera range at once. A house shows either
/// its near or its far set, with at most one entity per finish.
/// Forges add one for their brick.
const ENTITIES: usize = 120;
/// Point lights are the costly part of a lamp. Later lamps only glow.
const LIGHTS: usize = 8;
/// Spends the budget in this order, so a crowded town still gets every kind.
const CYCLE: [PropKind; 4] = [
    PropKind::Lamp,
    PropKind::Planter,
    PropKind::Lamp,
    PropKind::Banner,
];

/// From the street centreline: past the 1.5 m lane edge, inside the 1.875 m eave.
const LAMP_OFFSET_MM: i32 = 1650;
/// Along the street from each house centre. The short pair fits beside the
/// plaza and the long pair clears the verge trees.
const LAMP_ALONG_MM: [i32; 4] = [-4100, -3400, 3400, 4100];
const LAMP_BASE_M: f32 = 0.12;
const LAMP_GAP_M: f32 = 3.5;
const TREE_GAP_M: f32 = 1.5;
const LANTERN_M: f32 = 2.47;
/// Along a side wall from the house centre, between the window and the quoins.
const BANNER_ALONG_MM: i32 = 1700;
/// Half a lot stride and some slack, so only the adjoining street counts.
const FRONTAGE_MM: i32 = 7000;
const HEM_M: f32 = 2.45;
const BRACKET_M: f32 = 3.72;
/// Centre of the shop badge above the foot of the wall, and out from it.
const BADGE_Y_M: f32 = HEM_M + 0.8;
const BADGE_Z_M: f32 = 0.33;
/// Warm dark ground between the rim and the boss of the badge.
const BADGE_FIELD: u32 = 0x5c4428;
/// Rings of the square badge from the outside in: half width, then height above
/// its middle plane. The cloth ends 0.013 m from the same plane.
pub(crate) const BADGE_EDGE_M: Vec2 = Vec2::new(0.08, 0.015);
const BADGE_CREST_OUT_M: Vec2 = Vec2::new(0.074, 0.021);
pub(crate) const BADGE_CREST_IN_M: Vec2 = Vec2::new(0.068, 0.021);
pub(crate) const BADGE_FIELD_OUT_M: Vec2 = Vec2::new(0.062, 0.016);
pub(crate) const BADGE_FIELD_IN_M: Vec2 = Vec2::new(0.028, 0.016);
pub(crate) const BADGE_BOSS_M: Vec2 = Vec2::new(0.022, 0.021);
/// Centre of each planter: beside the 1.55 m steps, in front of the plinth.
const PLANTER_M: Vec2 = Vec2::new(1., 0.62);

impl PropKind {
    pub(crate) const ALL: [Self; 3] = [Self::Lamp, Self::Banner, Self::Planter];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Lamp => "street lamp",
            Self::Banner => "street banner",
            Self::Planter => "street planter",
        }
    }

    /// Finishes in `model`, and so entities per prop.
    fn entities(self) -> usize {
        match self {
            Self::Lamp => 2,
            Self::Banner | Self::Planter => 1,
        }
    }

    /// The shared model in metres, one part per finish.
    pub(crate) fn model(self) -> Vec<Part> {
        let mut kit = Kit::default();
        match self {
            Self::Lamp => lamp(&mut kit),
            Self::Banner => banner(&mut kit),
            Self::Planter => planters(&mut kit),
        }
        batch(kit.0.iter())
    }
}

fn lamp(kit: &mut Kit) {
    use Finish::*;
    kit.shape("post", Iron, |brush| {
        // The foot runs below ground so a slope never opens a gap under it.
        let post = [
            (0., -0.3),
            (LAMP_BASE_M, -0.3),
            (LAMP_BASE_M, 0.12),
            (0.085, 0.2),
            (0.085, 0.5),
            (0.05, 0.58),
            (0.064, 0.64),
            (0.04, 0.71),
            (0.03, 2.08),
            (0.058, 2.13),
            (0.032, 2.19),
            (0.115, 2.28),
            (0.115, 2.32),
            (0., 2.32),
        ];
        lathe(brush, &post, Vec3::ZERO, IRON);
    });
    kit.shape("lamp hood", Iron, |brush| {
        let hood = [
            (0., 2.62),
            (0.185, 2.62),
            (0.185, 2.645),
            (0.075, 2.76),
            (0.075, 2.79),
            (0., 2.79),
        ];
        lathe(brush, &hood, Vec3::ZERO, IRON);
    });
    // Runs along the street, clear of the lane, with wrought-iron scroll finials.
    kit.block(
        "ladder rest",
        Iron,
        IRON,
        Vec3::Y * 2.02,
        Vec3::new(0.026, 0.026, 0.32),
    );
    // Victorian wrought-iron S-scroll lantern cradle brackets and crown cresting along the street axis.
    let cradle = [
        Vec2::new(0.032, 2.03),
        Vec2::new(0.105, 2.07),
        Vec2::new(0.155, 2.14),
        Vec2::new(0.145, 2.22),
        Vec2::new(0.105, 2.295),
    ];
    let crest = [
        Vec2::new(0.165, 2.64),
        Vec2::new(0.145, 2.71),
        Vec2::new(0.105, 2.755),
        Vec2::new(0.068, 2.78),
    ];
    for side in [-1., 1.] {
        let pose = Transform::from_rotation(Quat::from_rotation_y(-side * FRAC_PI_2));
        kit.shape("lantern scroll", Iron, |brush| {
            iron_scroll(brush, &cradle, 0.011, [-0.011, 0.011], pose, IRON);
        });
        kit.shape("lantern crest", Iron, |brush| {
            iron_scroll(brush, &crest, 0.009, [-0.009, 0.009], pose, IRON);
        });
        kit.block(
            "ladder finial",
            Iron,
            TRIM,
            Vec3::new(0., 2.02, side * 0.165),
            Vec3::splat(0.03),
        );
    }
    kit.shape("lantern bars", Iron, |brush| {
        for i in 0..6 {
            let (sin, cos) = (TAU * i as f32 / 6.).sin_cos();
            let [foot, head] =
                [(0.108, 2.31), (0.156, 2.63)].map(|(r, y)| Vec3::new(r * sin, y, r * cos));
            let pose = Transform::from_translation((foot + head) / 2.)
                .with_rotation(Quat::from_rotation_arc(Vec3::Y, (head - foot).normalize()));
            let size = Vec3::new(0.018, foot.distance(head), 0.018);
            cuboid(brush, pose, size, IRON);
        }
    });
    let collar = [(0., 0.96), (0.052, 0.96), (0.052, 1.), (0., 1.)];
    let finial = [(0., 2.78), (0.035, 2.78), (0.042, 2.83), (0., 2.9)];
    kit.shape("lamp trim", Iron, |brush| {
        for profile in [&collar, &finial] {
            lathe(brush, profile, Vec3::ZERO, TRIM);
        }
    });
    kit.shape("lamp glass", Glass, |brush| {
        let pane = [(0., 2.315), (0.098, 2.315), (0.146, 2.625), (0., 2.625)];
        // The material holds the paper colour.
        lathe(brush, &pane, Vec3::ZERO, 0xffffff);
    });
}

// A blade sign: the cloth hangs in the plane of the bracket and the wall normal.
// Its arm shares the cloth's fine-grained sheet, so the whole prop is one entity.
fn banner(kit: &mut Kit) {
    for (y, z, height, depth, rgb) in [
        (BRACKET_M, 0.29, 0.05, 0.6, IRON),
        (BRACKET_M - 0.08, 0.02, 0.42, 0.06, IRON),
        (BRACKET_M, 0.6, 0.08, 0.03, TRIM),
    ] {
        kit.block(
            "banner bracket",
            Finish::Plaster,
            rgb,
            Vec3::new(0., y, z),
            Vec3::new(0.05, height, depth),
        );
    }
    // Victorian wrought-iron scrolled brace above and beneath the blade sign arm.
    let bracket_pose = Transform::from_rotation(Quat::from_rotation_y(-FRAC_PI_2));
    let upper_scroll = [
        Vec2::new(0.04, BRACKET_M + 0.14),
        Vec2::new(0.15, BRACKET_M + 0.12),
        Vec2::new(0.28, BRACKET_M + 0.07),
        Vec2::new(0.42, BRACKET_M + 0.03),
    ];
    let lower_scroll = [
        Vec2::new(0.14, BRACKET_M - 0.22),
        Vec2::new(0.21, BRACKET_M - 0.14),
        Vec2::new(0.32, BRACKET_M - 0.06),
        Vec2::new(0.44, BRACKET_M - 0.02),
    ];
    for curve in [&upper_scroll, &lower_scroll] {
        kit.shape("banner scroll", Finish::Plaster, |brush| {
            iron_scroll(brush, curve, 0.011, [-0.012, 0.012], bracket_pose, IRON);
        });
    }
    let (near, far, top) = (-0.13, -0.53, BRACKET_M - 0.015);
    let middle = (near + far) / 2.;
    // A gold sheet shows as piping around the cloth laid over both its faces.
    for (inset, half, notch, rgb) in [(0., 0.009, 0.2, TRIM), (0.035, 0.013, 0.24, CURTAINS[0])] {
        // From the notch of the swallowtail. The turn below sends -X outward.
        let outline = [
            (middle, HEM_M + notch),
            (near - inset, HEM_M + 2. * inset),
            (near - inset, top - inset),
            (far + inset, top - inset),
            (far + inset, HEM_M + 2. * inset),
        ]
        .map(Vec2::from);
        let pose = Transform::from_rotation(Quat::from_rotation_y(FRAC_PI_2));
        kit.shape("banner cloth", Finish::Plaster, |brush| {
            extrude(
                brush,
                &outline,
                &fan(outline.len()),
                [-half, half],
                pose,
                |_| rgb,
            );
        });
    }
    kit.shape("banner badge", Finish::Plaster, medallion);
}

/// The badge in the space of its banner: local X leaves the cloth and the
/// square stands on one corner.
pub(crate) fn badge_pose() -> Transform {
    Transform::from_xyz(0., BADGE_Y_M, BADGE_Z_M).with_rotation(Quat::from_rotation_x(FRAC_PI_4))
}

/// Corner `k` of a badge ring, counterclockwise when seen from `side` of the cloth.
pub(crate) fn badge_corner(ring: Vec2, side: f32, k: usize) -> Vec3 {
    const CORNERS: [Vec2; 4] = [
        Vec2::new(1., 1.),
        Vec2::new(-1., 1.),
        Vec2::new(-1., -1.),
        Vec2::new(1., -1.),
    ];
    let at = CORNERS[k % 4] * ring.x;
    Vec3::new(side * ring.y, at.x, side * at.y)
}

/// One closed solid: a bevelled iron rim, a sunk painted field and a small iron
/// boss on both faces. The iron is a vertex mask, so the badge stays in the
/// cloth's plaster batch.
fn medallion(brush: &mut Brush) {
    let pose = badge_pose();
    let mut quad = |points: [Vec3; 4], iron: bool| {
        let [a, b, c, d] = points.map(|p| pose.transform_point(p));
        for half in [[a, b, c], [a, c, d]] {
            if iron {
                brush.iron_triangle(half, IRON);
            } else {
                brush.triangle(half, BADGE_FIELD);
            }
        }
    };
    for side in [-1., 1.] {
        let at = |ring, k| badge_corner(ring, side, k);
        for (outer, inner, iron) in [
            (BADGE_EDGE_M, BADGE_CREST_OUT_M, true),
            (BADGE_CREST_OUT_M, BADGE_CREST_IN_M, true),
            (BADGE_CREST_IN_M, BADGE_FIELD_OUT_M, true),
            (BADGE_FIELD_OUT_M, BADGE_FIELD_IN_M, false),
            (BADGE_FIELD_IN_M, BADGE_BOSS_M, true),
        ] {
            for k in 0..4 {
                let points = [
                    at(outer, k),
                    at(outer, k + 1),
                    at(inner, k + 1),
                    at(inner, k),
                ];
                quad(points, iron);
            }
        }
        quad([0, 1, 2, 3].map(|k| at(BADGE_BOSS_M, k)), true);
    }
    // The outer wall joins the two faces.
    let front = |k| badge_corner(BADGE_EDGE_M, 1., k);
    let back = |k| front(k) * Vec3::new(-1., 1., 1.);
    for k in 0..4 {
        quad([back(k), back(k + 1), front(k + 1), front(k)], true);
    }
}

// Stone and leaves share the plaster sheet, which keeps the pair to one entity.
fn planters(kit: &mut Kit) {
    use Finish::Plaster;
    const URN: [(f32, f32); 10] = [
        (0., 0.06),
        (0.13, 0.06),
        (0.075, 0.16),
        (0.13, 0.25),
        (0.18, 0.44),
        (0.2, 0.46),
        (0.2, 0.52),
        (0.16, 0.52),
        (0.15, 0.48),
        (0., 0.48),
    ];
    for side in [-1., 1.] {
        let foot = Vec3::new(side * PLANTER_M.x, 0., PLANTER_M.y);
        // Grounded stone plinth descends below grade so sloping lots never show a gap.
        kit.block(
            "planter foot",
            Plaster,
            STONES[0],
            foot - Vec3::Y * 0.14,
            Vec3::new(0.32, 0.36, 0.32),
        );
        kit.block(
            "planter plinth cap",
            Plaster,
            STONES[1],
            foot + Vec3::Y * 0.06,
            Vec3::new(0.35, 0.045, 0.35),
        );
        kit.shape("planter urn", Plaster, |brush| {
            lathe(brush, &URN, foot, STONES[0]);
        });
        let blooms = posy().translated_by(foot + Vec3::Y * 0.47);
        kit.add("planter blooms", Plaster, blooms);
    }
}

type Spot = [i32; 2];

/// Lamp candidates in whole X/Z millimetres with the yaw of their street.
/// Houses in one row share spots, and the set drops the repeats.
fn lamp_spots(valley: &Valley, region: &Region) -> Vec<(Spot, f32)> {
    let mut spots = BTreeSet::new();
    for road in &region.settlement.roads {
        let [w, d] = road.size_xz_mm;
        let [road_x, _, road_z] = road.centre.0;
        for house in &valley.houses {
            let [x, _, z] = house.base.0;
            for step in LAMP_ALONG_MM {
                for side in [-LAMP_OFFSET_MM, LAMP_OFFSET_MM] {
                    spots.insert(if d > w {
                        ([road_x + side, z + step], false)
                    } else {
                        ([x + step, road_z + side], true)
                    });
                }
            }
        }
    }
    spots
        .into_iter()
        .map(|(at, turned)| (at, if turned { FRAC_PI_2 } else { 0. }))
        .collect()
}

/// Orders spots by distance from the plaza, then by coordinate.
fn nearest_first<T>(hub: Spot, mut spots: Vec<(Spot, T)>) -> impl Iterator<Item = (Spot, T)> {
    spots.sort_by_key(|&(at, _)| {
        let [x, z] = [0, 1].map(|axis| i64::from(at[axis] - hub[axis]));
        (x * x + z * z, at)
    });
    spots.into_iter()
}

fn lamps(valley: &Valley, region: &Region, hub: Spot) -> Vec<Prop> {
    let centre = Vec3::from_array(region.settlement.centre.metres());
    let mut lamps_at: Vec<Vec2> = lamp_sites(valley, centre)
        .iter()
        .map(|(foot, _)| foot.translation.xz())
        .collect();
    let trees_at: Vec<Vec2> = verge(valley, region)
        .iter()
        .filter(|plant| plant.tree)
        .map(|plant| plant.at.xz())
        .collect();
    let mut lamps = vec![];
    for ([x, z], yaw) in nearest_first(hub, lamp_spots(valley, region)) {
        let xz = Vec2::new(x as f32, z as f32) / 1000.;
        let near = |others: &[Vec2], gap: f32| others.iter().any(|p| p.distance(xz) < gap);
        if paved(region, xz, LAMP_BASE_M)
            || !valley.clear(xz)
            || near(&lamps_at, LAMP_GAP_M)
            || near(&trees_at, TREE_GAP_M)
        {
            continue;
        }
        lamps_at.push(xz);
        lamps.push(Prop {
            kind: PropKind::Lamp,
            at: valley.point(xz),
            yaw,
        });
    }
    lamps
}

/// Side walls of two-storey houses that face a north-south street. Lower
/// walls leave too little room between head height and the cornice.
fn banner_spots(valley: &Valley, region: &Region) -> Vec<(Spot, (f32, i32))> {
    let mut spots = vec![];
    for house in valley.houses.iter().filter(|house| two_storeys(house)) {
        let [x, y, z] = house.base.0;
        for side in [-1, 1] {
            let faces_street = region.settlement.roads.iter().any(|road| {
                let [w, d] = road.size_xz_mm;
                let gap = (road.centre.0[0] - x) * side;
                d > w && (1..FRONTAGE_MM).contains(&gap)
            });
            if faces_street {
                let wall = x + side * house.size_mm[0] as i32 / 2;
                let yaw = side as f32 * FRAC_PI_2;
                spots.push(([wall, z + BANNER_ALONG_MM], (yaw, y)));
            }
        }
    }
    spots
}

/// Furnishes the streets from the plaza outward until the entity budget is
/// spent. The houses must already be in `valley`.
pub(crate) fn dress(valley: &Valley, region: &Region) -> Vec<Prop> {
    let [x, _, z] = region.settlement.centre.0;
    let hub = [x, z];
    let on_wall = |kind, spots| -> Vec<Prop> {
        nearest_first(hub, spots)
            .map(|([x, z], (yaw, y))| Prop {
                kind,
                at: Vec3::new(x as f32, y as f32, z as f32) / 1000.,
                yaw,
            })
            .collect()
    };
    let doors = valley.houses.iter().map(|house| {
        let [x, y, z] = house.base.0;
        ([x, z + house.size_mm[2] as i32 / 2], (0., y))
    });
    let mut queues = [
        (PropKind::Lamp, lamps(valley, region, hub)),
        (
            PropKind::Banner,
            on_wall(PropKind::Banner, banner_spots(valley, region)),
        ),
        (
            PropKind::Planter,
            on_wall(PropKind::Planter, doors.collect()),
        ),
    ]
    .map(|(kind, props)| (kind, props.into_iter()));
    let mut next = |wanted| {
        let (_, queue) = queues.iter_mut().find(|(kind, _)| *kind == wanted)?;
        queue.next()
    };
    // Only forges are built of brick.
    let forges = valley
        .houses
        .iter()
        .filter(|h| h.kind == elnath_core::BuildingKind::Forge);
    let walls = valley.houses.len() * (Finish::ALL.len() - 1) + forges.count();
    let mut budget = ENTITIES.saturating_sub(walls);
    let mut props = vec![];
    loop {
        let before = props.len();
        for kind in CYCLE {
            if budget >= kind.entities()
                && let Some(prop) = next(kind)
            {
                budget -= kind.entities();
                props.push(prop);
            }
        }
        if props.len() == before {
            return props;
        }
    }
}

/// Light centres for the lamps nearest the plaza.
pub(crate) fn lights(props: &[Prop]) -> impl Iterator<Item = Vec3> {
    props
        .iter()
        .filter(|prop| prop.kind == PropKind::Lamp)
        .take(LIGHTS)
        .map(|prop| prop.at + Vec3::Y * LANTERN_M)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        facade::{
            EAVE_M, Facade,
            tests::{HEAD_ROOM_M, TOLERANCE_M, bundles, vectors, volume},
        },
        masonry::tests::floats,
    };
    use elnath_sim::Simulation;

    const PLACE_GAP_M: f32 = 0.6;
    const HALF_DOOR_M: f32 = 0.66;
    const HALF_STEPS_M: f32 = 0.775;
    const LANE_HALF_M: f32 = 1.5;
    /// Four quads of field on each face of the badge.
    const BADGE_FIELD_VERTICES: usize = 6 * 4 * 2;
    /// Rim, boss sides and boss cap on each face, then the outer wall.
    pub(crate) const BADGE_IRON_VERTICES: usize = 6 * (17 * 2 + 4);

    /// Seed, lamps and banners of every 9-lot test town. Each has 9 planter pairs.
    const NINE_LOT_TOWNS: [(u64, usize, usize); 37] = [
        (0, 21, 5),
        (1, 21, 5),
        (4, 21, 6),
        (5, 22, 3),
        (8, 22, 6),
        (10, 22, 7),
        (12, 22, 6),
        (14, 20, 7),
        (15, 20, 7),
        (17, 21, 10),
        (18, 21, 7),
        (20, 21, 4),
        (21, 20, 5),
        (23, 21, 4),
        (24, 21, 5),
        (25, 22, 5),
        (28, 21, 4),
        (30, 21, 8),
        (31, 22, 8),
        (32, 21, 4),
        (34, 22, 5),
        (35, 20, 6),
        (37, 22, 5),
        (40, 21, 5),
        (44, 22, 4),
        (45, 21, 3),
        (46, 22, 3),
        (47, 21, 8),
        (48, 20, 8),
        (51, 21, 6),
        (53, 22, 6),
        (55, 22, 5),
        (56, 22, 7),
        (58, 21, 5),
        (59, 20, 9),
        (61, 22, 3),
        (62, 22, 8),
    ];

    fn settled(region: &Region) -> Valley {
        Valley::new(region)
    }

    fn points(kind: PropKind) -> Vec<Vec3> {
        kind.model()
            .iter()
            .flat_map(|part| vectors(&part.mesh, Mesh::ATTRIBUTE_POSITION))
            .collect()
    }

    fn range(points: &[Vec3], axis: impl Fn(&Vec3) -> f32) -> [f32; 2] {
        points
            .iter()
            .map(axis)
            .fold([f32::MAX, f32::MIN], |[lo, hi], v| [lo.min(v), hi.max(v)])
    }

    #[test]
    fn street_models_are_closed_and_hold_their_dimensions() {
        for kind in PropKind::ALL {
            let model = kind.model();
            assert_eq!(model.len(), kind.entities(), "{kind:?}");
            for part in &model {
                assert!(volume(&part.mesh).unwrap() > 0., "{kind:?}");
                for normal in vectors(&part.mesh, Mesh::ATTRIBUTE_NORMAL) {
                    assert!(normal.is_normalized(), "{kind:?} {normal}");
                }
            }
            let triangles: usize = model.iter().map(|p| p.mesh.count_vertices() / 3).sum();
            println!("{kind:?}: {triangles} triangles");
            assert!(triangles <= 2000, "{kind:?} {triangles}");
        }

        let lamp = points(PropKind::Lamp);
        assert!((range(&lamp, |p| p.y)[1] - 2.9).abs() < TOLERANCE_M);
        for p in &lamp {
            if p.y <= 0.2 {
                assert!(p.xz().length() <= 0.12 + TOLERANCE_M, "{p}");
            }
            // Between the lane edge below head height and the eave above it.
            assert!(p.x.abs() < 0.225, "{p}");
            assert!(p.y >= HEAD_ROOM_M || p.x.abs() < 0.15, "{p}");
        }

        let banner = points(PropKind::Banner);
        assert!(range(&banner, |p| p.y)[0] >= HEAD_ROOM_M);
        assert!(range(&banner, |p| p.z)[1] <= EAVE_M);

        let planter = points(PropKind::Planter);
        assert!(range(&planter, |p| p.x.abs())[0] >= HALF_STEPS_M.max(HALF_DOOR_M));
        assert!(range(&planter, |p| p.z)[0] > 0.13);
    }

    #[test]
    fn the_badge_relief_adds_no_entity_to_the_banner() {
        let model = PropKind::Banner.model();
        assert_eq!(model.len(), 1);
        assert_eq!(model[0].finish, Finish::Plaster);

        // Proud of the cloth on both faces and inside its outline.
        let mut brush = Brush::default();
        medallion(&mut brush);
        let relief = brush.finish();
        let rim = vectors(&relief, Mesh::ATTRIBUTE_POSITION);
        let sheet = vectors(&model[0].mesh, Mesh::ATTRIBUTE_POSITION);
        let near = |a: Vec3, b: Vec3| a.distance(b) < TOLERANCE_M;
        assert!(rim.iter().all(|&p| sheet.iter().any(|&q| near(p, q))));
        let [back, front] = range(&rim, |p| p.x);
        assert!(back < -0.013 && front > 0.013 && (back + front).abs() < 1e-6);
        let [near, far] = range(&rim, |p| p.z);
        assert!(near > 0.165 && far < 0.495, "{near} {far}");
        // Narrow, with a bevel that turns away from the flat of the face.
        const { assert!(BADGE_EDGE_M.x - BADGE_FIELD_OUT_M.x <= 0.02) };
        let normals = vectors(&relief, Mesh::ATTRIBUTE_NORMAL);
        assert!(normals.iter().any(|n| (0.5..0.95).contains(&n.x.abs())));

        // The badge comes last in the one plaster mesh. All of it but the sunk
        // field is masked as iron, and nothing before it is.
        let linear = |rgb: u32, alpha| {
            let [_, r, g, b] = rgb.to_be_bytes();
            let color = Color::srgb_u8(r, g, b).to_linear();
            color.with_alpha(alpha).to_f32_array()
        };
        let painted = floats::<4>(&relief, Mesh::ATTRIBUTE_COLOR);
        let count = |want| painted.iter().filter(|&&c| c == want).count();
        assert_eq!(painted.len(), 6 * (2 * 21 + 4));
        assert_eq!(count(linear(BADGE_FIELD, 1.)), BADGE_FIELD_VERTICES);
        assert_eq!(count(linear(IRON, 0.)), BADGE_IRON_VERTICES);
        assert_eq!(painted.len(), BADGE_FIELD_VERTICES + BADGE_IRON_VERTICES);
        let depth = BADGE_FIELD_OUT_M.y;
        for (at, color) in rim.iter().zip(&painted) {
            let field = color[3] == 1.;
            assert!(!field || (at.x.abs() - depth).abs() < 1e-6, "{at}");
        }
        let colors = floats::<4>(&model[0].mesh, Mesh::ATTRIBUTE_COLOR);
        let (cloth, badge) = colors.split_at(colors.len() - painted.len());
        assert_eq!(badge, painted);
        assert!(cloth.iter().all(|c| c[3] == 1.));
    }

    #[test]
    fn only_the_badge_is_masked_as_iron() {
        for kind in PropKind::ALL {
            for part in kind.model() {
                let colors = floats::<4>(&part.mesh, Mesh::ATTRIBUTE_COLOR);
                let masked = colors.iter().filter(|c| c[3] != 1.).count();
                let badge = kind == PropKind::Banner;
                assert_eq!(masked, usize::from(badge) * BADGE_IRON_VERTICES, "{kind:?}");
            }
        }
        let mut walls = 0;
        for bundle in bundles() {
            for house in &settled(&bundle.region).houses {
                let Facade { near, far } = Facade::build(house);
                for part in near.iter().chain(&far) {
                    let colors = floats::<4>(&part.mesh, Mesh::ATTRIBUTE_COLOR);
                    assert!(colors.iter().all(|c| c[3] == 1.), "{}", part.name);
                    walls += 1;
                }
            }
        }
        assert!(walls > 0);
    }

    #[test]
    fn banners_swing_downwind_and_stay_clear() {
        let model = points(PropKind::Banner);
        let hem = Vec3::new(0., HEM_M, 0.33);
        for yaw in [-FRAC_PI_2, 0., 0.7, FRAC_PI_2] {
            let prop = Prop {
                kind: PropKind::Banner,
                at: Vec3::new(12., 3., -7.),
                yaw,
            };
            let rest = prop.pose();
            let to_rest = rest.to_matrix().inverse();
            let banner = prop.sway().unwrap();
            assert!(
                banner
                    .pose(Vec3::ZERO, 0.4)
                    .transform_point(hem)
                    .abs_diff_eq(rest.transform_point(hem), 1e-5)
            );
            for angle in 0..16 {
                let air = Quat::from_rotation_y(angle as f32 * TAU / 16.) * Vec3::X;
                for speed in [0.5, 2.6, 6.5, 10., 1e6] {
                    for tick in 0..24 {
                        let pose = banner.pose(air * speed, tick as f32 / 16.);
                        assert!(pose.is_finite());
                        let turn = pose.rotation.angle_between(rest.rotation);
                        assert!(turn <= Hold::Banner.limit_rad() + 1e-4, "{turn}");
                        for &p in &model {
                            let local = to_rest.transform_point3(pose.transform_point(p));
                            assert!(local.y >= HEAD_ROOM_M, "{local}");
                            assert!((local.z - p.z).abs() < 1e-4, "{local}");
                        }
                    }
                }
            }
            // Averaged over one flutter, the hem moves with the wind.
            for side in [-1., 1.] {
                let air = rest.rotation * Vec3::X * side * 6.5;
                let drift: f32 = (0..24)
                    .map(|i| {
                        let pose = banner.pose(air, i as f32 / 16.);
                        (pose.transform_point(hem) - rest.transform_point(hem)).dot(air)
                    })
                    .sum();
                assert!(drift > 0., "{yaw} {side}");
            }
        }
    }

    #[test]
    fn a_full_swing_misses_the_side_walls() {
        // The cloth, its piping and a full swing either way.
        let cloth = points(PropKind::Banner)
            .into_iter()
            .filter(|p| p.y < BRACKET_M - 0.02 && p.z > 0.1)
            .collect::<Vec<_>>();
        let near = range(&cloth, |p| p.z)[0];
        let reach = (BRACKET_M - HEM_M) * Hold::Banner.limit_rad().sin() + 0.02;
        let mut walls = 0;
        for bundle in bundles() {
            let houses = &bundle.region.settlement.buildings;
            for house in houses.iter().filter(|house| two_storeys(house)) {
                walls += 2;
                let half = house.size_mm[0] as f32 / 2000.;
                for part in Facade::build(house).near {
                    let vertices = vectors(&part.mesh, Mesh::ATTRIBUTE_POSITION);
                    for face in vertices.as_chunks::<3>().0 {
                        // Bounds of each triangle, folded onto one side wall.
                        let [low, high] = range(face, |p| p.y);
                        let [back, front] = range(face, |p| p.z - BANNER_ALONG_MM as f32 / 1000.);
                        let out = range(face, |p| p.x.abs() - half)[1];
                        let level = low < BRACKET_M - 0.1 && high > HEM_M;
                        let beside = back < reach && front > -reach;
                        assert!(
                            !(level && beside) || out < near,
                            "{} {face:?} {out}",
                            part.name
                        );
                    }
                }
            }
        }
        assert!(walls > 0);
        println!("{walls} side walls clear a {near:.3} m gap");
    }

    #[test]
    fn street_props_keep_routes_clear() {
        let models = PropKind::ALL.map(points);
        let mut largest = [0; 5];
        let mut full_town = 0;
        let mut nine_lots = Vec::new();
        for bundle in bundles() {
            let region = &bundle.region;
            let valley = settled(region);
            let props = dress(&valley, region);
            assert_eq!(props, dress(&valley, region));
            if valley.houses.is_empty() {
                assert!(props.is_empty());
                continue;
            }
            let sim = Simulation::new(bundle, 1).unwrap();
            let metres = |[x, z]: [i32; 2]| Vec2::new(x as f32, z as f32) / 1000.;
            let slots = 0..sim.residents().len();
            let doorsteps: Vec<_> = slots
                .clone()
                .map(|slot| metres(sim.doorstep(slot).unwrap()))
                .collect();
            let work: Vec<_> = slots
                .flat_map(|slot| [sim.bench(slot).unwrap(), sim.plot(slot).unwrap()])
                .map(metres)
                .collect();
            assert_eq!(doorsteps.len(), valley.houses.len());

            for prop in &props {
                let seed = region.id.seed;
                let pose = prop.pose();
                let model = &models[PropKind::ALL.iter().position(|k| *k == prop.kind).unwrap()];
                for p in model.iter().map(|&p| pose.transform_point(p)) {
                    let xz = p.xz();
                    // Sample every vertex: each solid is narrower than the gaps.
                    if p.y < prop.at.y + HEAD_ROOM_M {
                        assert!(!paved(region, xz, 0.), "{seed} {prop:?} {p}");
                        for house in &valley.houses {
                            let from = (xz - Vec3::from_array(house.base.metres()).xz()).abs();
                            let half =
                                Vec2::new(house.size_mm[0] as f32, house.size_mm[2] as f32) / 2000.;
                            assert!(from.cmpgt(half).any(), "{seed} {prop:?} {p}");
                        }
                    }
                    let exempt = prop.kind == PropKind::Planter;
                    for place in work.iter().chain(doorsteps.iter().filter(|_| !exempt)) {
                        let gap = place.distance(xz);
                        assert!(gap >= PLACE_GAP_M, "{seed} {prop:?} {gap}");
                    }
                    // Nobody's door width is blocked out to the lane.
                    for house in &valley.houses {
                        let [x, _, z] = house.base.metres();
                        let front = z + house.size_mm[2] as f32 / 2000.;
                        let ahead = (front..front + LANE_HALF_M).contains(&xz.y);
                        assert!(
                            !ahead || (xz.x - x).abs() >= HALF_DOOR_M,
                            "{seed} {prop:?} {p}"
                        );
                    }
                }
            }

            let count = |kind| props.iter().filter(|prop| prop.kind == kind).count();
            let [lamps, banners, planters] = PropKind::ALL.map(count);
            assert!(lamps > 0 && banners > 0 && planters > 0);
            let lit: Vec<_> = lights(&props).collect();
            assert_eq!(lit.len(), lamps.min(LIGHTS));
            let hub = Vec3::from_array(region.settlement.centre.metres()).xz();
            let reach = |p: &Vec3| p.xz().distance(hub);
            assert!(lit.is_sorted_by(|a, b| reach(a) <= reach(b) + TOLERANCE_M));

            let props_used: usize = props.iter().map(|prop| prop.kind.entities()).sum();
            // Every house counts its larger set, and only one set is in range.
            let houses_used: usize = valley
                .houses
                .iter()
                .map(|house| {
                    let Facade { near, far } = Facade::build(house);
                    near.len().max(far.len())
                })
                .sum();
            assert!(houses_used + props_used <= 120);
            let lots = valley.houses.len();
            if lots == 16 {
                full_town += 1;
                assert_eq!([lamps, banners, planters], [7, 3, 4]);
            }
            if lots == 9 {
                assert_eq!(planters, 9);
                nine_lots.push((region.id.seed, lamps, banners));
            }
            println!(
                "seed {}: {lots} lots, {lamps} lamps, {banners} banners, {planters} planter pairs, {houses_used} + {props_used} entities",
                region.id.seed
            );
            for (max, value) in largest.iter_mut().zip([
                lamps,
                banners,
                planters,
                props_used,
                houses_used + props_used,
            ]) {
                *max = value.max(*max);
            }
        }
        assert!(full_town > 0);
        assert_eq!(nine_lots, NINE_LOT_TOWNS);
        println!("largest lamps, banners, planter pairs, props, total: {largest:?}");
    }

    // Every house in a full town takes each profile in turn.
    #[test]
    fn facade_profiles_keep_the_street_entity_and_light_caps() {
        use crate::facade::tests::dressed;
        let mut full_town = 0;
        for bundle in bundles() {
            let mut region = bundle.region.clone();
            if region.settlement.buildings.len() != 16 {
                continue;
            }
            full_town += 1;
            let plain = dress(&settled(&region), &region);
            let houses = region.settlement.buildings.clone();
            for profile in 0..3 {
                region.settlement.buildings = houses
                    .iter()
                    .map(|house| dressed(house)[profile].clone())
                    .collect();
                let props = dress(&settled(&region), &region);
                assert_eq!(props, plain, "a profile moved the street props");
                let used: usize = props.iter().map(|prop| prop.kind.entities()).sum();
                let built: usize = region
                    .settlement
                    .buildings
                    .iter()
                    .map(|house| {
                        let Facade { near, far } = Facade::build(house);
                        near.len().max(far.len())
                    })
                    .sum();
                assert!(built + used <= ENTITIES, "{built} + {used} entities");
                assert!(lights(&props).count() <= LIGHTS);
            }
        }
        assert!(full_town > 0);
    }

    #[test]
    fn crowned_road_has_camber_analytic_normals_valid_tangents_and_flat_crossings() {
        use crate::masonry::tests::{assert_reference_tangents, floats};
        let crossings = [[-2., 2.], [7., 10.]];
        for size in [Vec2::new(2.68, 36.), Vec2::new(36., 2.68)] {
            let mesh = crowned_road(size, &crossings);
            let positions = floats::<3>(&mesh, Mesh::ATTRIBUTE_POSITION);
            let normals = floats::<3>(&mesh, Mesh::ATTRIBUTE_NORMAL);
            assert!(!positions.is_empty());
            assert_eq!(positions.len(), normals.len());
            for (p, n) in positions.iter().zip(&normals) {
                let p = Vec3::from(*p);
                let n = Vec3::from(*n);
                assert!(p.is_finite(), "non-finite road vertex {p}");
                assert!(n.is_finite() && (n.length() - 1.).abs() < 1e-4, "{n}");
                assert!(n.y > 0.95, "road normal tilted too far: {n}");
            }
            assert_reference_tangents(&mesh, 1e-2);
            // Mid-block centreline holds the full crown camber; gutter edges and crossings sit at 0.
            let mid = if size.x > size.y {
                Vec2::new(-8., 0.)
            } else {
                Vec2::new(0., -8.)
            };
            assert!((crown_offset_m(size, mid, &crossings) - CROWN_CAMBER_M).abs() < 1e-5);
            let gutter = if size.x > size.y {
                Vec2::new(-8., size.y / 2.)
            } else {
                Vec2::new(size.x / 2., -8.)
            };
            assert!(crown_offset_m(size, gutter, &crossings).abs() < 1e-5);
            assert!(crown_offset_m(size, Vec2::ZERO, &crossings).abs() < 1e-5);
        }
    }

    #[test]
    fn crowned_road_triangles_match_placement_height_within_0_3_mm() {
        // Open road, one and two crossings, and stretches shorter than two tapers.
        let cases: [(f32, f32, &[[f32; 2]]); 5] = [
            (2.68, 23.68, &[]),
            (2.68, 23.68, &[[-1.5, 1.5]]),
            (4.0, 12.0, &[[-2.0, 0.0], [0.8, 2.0]]),
            (3.68, 7.0, &[[1.7, 2.5], [-2.4, -1.1]]),
            (1.2, 1.3, &[]),
        ];
        for (width, length, spans) in cases {
            for size in [Vec2::new(width, length), Vec2::new(length, width)] {
                let mesh = crowned_road(size, spans);
                let points = mesh
                    .attribute(Mesh::ATTRIBUTE_POSITION)
                    .and_then(|values| values.as_float3())
                    .unwrap();
                let indices: Vec<usize> = mesh.indices().unwrap().iter().collect();
                let (mut worst, mut area) = (0_f32, 0.);
                for triangle in indices.as_chunks::<3>().0 {
                    let [a, b, c] = [0, 1, 2].map(|i| Vec3::from(points[triangle[i]]));
                    area += (b - a).xz().perp_dot((c - a).xz()).abs() / 2.;
                    for i in 0..=8 {
                        for j in 0..=8 - i {
                            let p = a + (b - a) * (i as f32 / 8.) + (c - a) * (j as f32 / 8.);
                            worst = worst.max((p.y - crown_offset_m(size, p.xz(), spans)).abs());
                        }
                    }
                }
                assert!(worst <= 0.0003, "{size} {spans:?}: {} mm", worst * 1000.);
                // The triangles cover the whole carriageway.
                assert!((area - size.x * size.y).abs() < 0.01, "{size} {area}");
            }
        }
    }

    #[test]
    fn paired_crossings_limit_the_crown_in_both_orientations() {
        let along_m = [0.0_f32, 0.2, 0.4, 0.6, 0.8];
        let rows: [(f32, [u32; 5]); 3] = [
            (
                0.0,
                [
                    0x0000_0000,
                    0x3b80_0000,
                    0x3c4c_cccd,
                    0x3b7f_ffff,
                    0x0000_0000,
                ],
            ),
            (
                1.0,
                [
                    0x0000_0000,
                    0x3b40_0000,
                    0x3c19_999a,
                    0x3b3f_ffff,
                    0x0000_0000,
                ],
            ),
            (2.0, [0x0000_0000; 5]),
        ];
        for spans in [[[-2.0_f32, 0.0], [0.8, 2.0]], [[0.8, 2.0], [-2.0, 0.0]]] {
            for (across, expected) in rows {
                let straight = along_m.map(|along| {
                    let at = Vec2::new(across, along);
                    crown_offset_m(Vec2::new(4.0, 12.0), at, &spans).to_bits()
                });
                assert_eq!(straight, expected, "straight {across} {spans:?}");
                let turned = along_m.map(|along| {
                    let at = Vec2::new(along, across);
                    crown_offset_m(Vec2::new(12.0, 4.0), at, &spans).to_bits()
                });
                assert_eq!(turned, expected, "turned {across} {spans:?}");
            }
        }
    }

    #[test]
    fn curb_runs_are_watertight_grounded_and_clear_intersections() {
        let mut brush = Brush::default();
        let cross = Rect::from_center_size(Vec2::ZERO, Vec2::new(12., 3.));
        let slabs = append_curb_runs(&mut brush, Vec3::ZERO, Vec2::new(3., 24.), &[cross], false);
        assert_eq!(slabs.len(), 4);
        let mesh = brush.finish();
        assert!(volume(&mesh).expect("watertight curbs") > 0.);
        let pts = vectors(&mesh, Mesh::ATTRIBUTE_POSITION);
        let nrms = vectors(&mesh, Mesh::ATTRIBUTE_NORMAL);
        assert!(pts.iter().all(|p| p.is_finite()));
        assert!(nrms.iter().all(|n| n.is_finite() && n.is_normalized()));
        // Curbs descend below grade and rise to CURB_HEIGHT_M.
        let [lo_y, hi_y] = range(&pts, |p| p.y);
        assert!((lo_y + CURB_SKIRT_M).abs() < TOLERANCE_M);
        assert!((hi_y - CURB_HEIGHT_M).abs() < TOLERANCE_M);
        // No curb vertex lies inside the crossing street mouth.
        assert!(pts.iter().all(|p| p.z.abs() >= 1.5 - 1e-3));
    }

    #[test]
    fn plaza_curb_corners_butt_cleanly_without_overlapping() {
        let mut brush = Brush::default();
        let plaza_size = Vec2::new(10., 8.);
        let road_east = Rect::from_center_size(Vec2::new(8., 0.), Vec2::new(8., 3.));
        let slabs = append_curb_runs(&mut brush, Vec3::ZERO, plaza_size, &[road_east], true);
        assert_eq!(slabs.len(), 5);
        let mesh = brush.finish();
        let vol = volume(&mesh).expect("watertight plaza curbs");
        assert!(vol > 0.);

        let rects: Vec<Rect> = slabs
            .iter()
            .map(|&(c, s)| Rect::from_center_size(c.xz(), s))
            .collect();
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                let overlap = a.intersect(*b);
                let area = overlap.size().x.max(0.) * overlap.size().y.max(0.);
                assert!(
                    area <= 1e-6,
                    "plaza curb spans overlap by {area} m^2: {a:?} vs {b:?}"
                );
            }
        }

        // Trimmed Z-edge runs stop at +-(half.x - CURB_WIDTH_M) so corners do not double-cover.
        let z_runs: Vec<_> = rects
            .iter()
            .filter(|r| (r.size().y - CURB_WIDTH_M).abs() < 1e-4)
            .collect();
        assert_eq!(z_runs.len(), 2);
        let expected_half_x = plaza_size.x / 2. - CURB_WIDTH_M;
        for run in z_runs {
            assert!((run.min.x + expected_half_x).abs() < 1e-4);
            assert!((run.max.x - expected_half_x).abs() < 1e-4);
        }

        // Mesh volume matches the exact non-overlapping profile area times emitted span lengths.
        const BEVEL_M: f32 = 0.022;
        let profile_area = CURB_WIDTH_M * (CURB_HEIGHT_M + CURB_SKIRT_M) - 0.5 * BEVEL_M * BEVEL_M;
        let total_len: f32 = slabs.iter().map(|&(_, s)| s.x.max(s.y)).sum();
        assert!(
            (vol - profile_area * total_len).abs() < 1e-3,
            "volume {vol} != expected {}",
            profile_area * total_len
        );
    }

    #[test]
    fn props_have_grounded_plinths_and_finite_ironwork_vertices() {
        for kind in PropKind::ALL {
            for part in kind.model() {
                let pts = vectors(&part.mesh, Mesh::ATTRIBUTE_POSITION);
                let nrms = vectors(&part.mesh, Mesh::ATTRIBUTE_NORMAL);
                assert!(pts.iter().all(|p| p.is_finite()));
                assert!(nrms.iter().all(|n| n.is_finite() && n.is_normalized()));
            }
        }
        // Both standing street props extend well below y = 0 so slopes never leave floating feet.
        assert!(range(&points(PropKind::Lamp), |p| p.y)[0] <= -0.25);
        assert!(range(&points(PropKind::Planter), |p| p.y)[0] <= -0.25);
    }
}
