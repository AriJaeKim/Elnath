//! Settlement facades. Every part is a closed solid in metres, local to the
//! house base with the street door on +Z, and parts batch by finish.
use crate::{
    garden::{Brush, flower_box},
    masonry::clad,
};
use bevy::prelude::*;
use elnath_core::{Building, BuildingKind, LotId};
use std::{
    collections::BTreeMap,
    f32::consts::{FRAC_PI_2, PI, TAU},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Finish {
    Stone,
    Brick,
    Plaster,
    Timber,
    Slate,
    Iron,
    Glass,
}

impl Finish {
    pub(crate) const ALL: [Self; 7] = [
        Self::Stone,
        Self::Brick,
        Self::Plaster,
        Self::Timber,
        Self::Slate,
        Self::Iron,
        Self::Glass,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Stone => "facade stone",
            Self::Brick => "facade brick",
            Self::Plaster => "facade plaster",
            Self::Timber => "facade timber",
            Self::Slate => "facade slate",
            Self::Iron => "facade iron",
            Self::Glass => "facade glass",
        }
    }
}

pub(crate) struct Part {
    pub name: &'static str,
    pub finish: Finish,
    pub mesh: Mesh,
    pub min_y_m: f32,
}

pub(crate) struct Facade {
    pub near: Vec<Part>,
    pub far: Vec<Part>,
}

impl Facade {
    /// Dimensions come from the lot, and all variation comes from `building.id`.
    pub(crate) fn build(building: &Building) -> Self {
        let (parts, plain_tread) = assemble(building);
        let mut near = batch(parts.iter());
        if let Some(glass) = near.iter_mut().find(|part| part.finish == Finish::Glass) {
            let [w, _, d] = building.size_mm.map(|mm| mm as f32 / 1000.);
            let ceiling = wall_height(building) - 0.20;
            let count = glass.mesh.count_vertices();
            let mut spans = Vec::with_capacity(count);
            // Follow batch's source order. A whole solid gets one span, including
            // its reveals, so interpolation can never cross storeys.
            for part in parts.iter().filter(|part| part.finish == Finish::Glass) {
                let span = pane_span(part, w, d, ceiling);
                spans.extend(std::iter::repeat_n(span, part.mesh.count_vertices()));
            }
            assert_eq!(spans.len(), count);
            glass.mesh.insert_attribute(Mesh::ATTRIBUTE_UV_1, spans);
        }
        Self {
            near,
            far: batch(distant(&parts, plain_tread.as_ref())),
        }
    }
}

/// The far set's parts. A forge's cut lowest tread draws whole out there.
fn distant<'a>(
    parts: &'a [Part],
    plain_tread: Option<&'a Part>,
) -> impl Iterator<Item = &'a Part> + Clone {
    let lowest = parts.iter().rposition(|part| part.name == "steps");
    parts
        .iter()
        .enumerate()
        .filter(|(_, part)| DISTANT.contains(&part.name))
        .map(move |(i, part)| match plain_tread {
            Some(plain) if Some(i) == lowest => plain,
            _ => part,
        })
}

fn pane_span(part: &Part, w: f32, d: f32, ceiling: f32) -> [f32; 2] {
    if part.name != "window panes" {
        return [0.; 2];
    }
    let (floor, top, reach) = if part.min_y_m > STRING_M {
        (STRING_M, ceiling, ORIEL_M)
    } else {
        (PLINTH_TOP_M, STRING_M, 0.)
    };
    let points = part
        .mesh
        .attribute(Mesh::ATTRIBUTE_POSITION)
        .unwrap()
        .as_float3()
        .unwrap();
    if points.iter().all(|&[x, y, z]| {
        x.abs() < w / 2. && floor < y && y < top && -d / 2. < z && z < d / 2. + reach
    }) {
        [floor, top]
    } else {
        [0.; 2]
    }
}

/// Side of the square ground cells whose houses draw as one.
pub(crate) const CELL_M: f32 = 16.;

/// The houses whose bases share one ground cell, merged by finish except glass.
pub(crate) struct Block {
    /// Origin of both versions, amid the bases. A lone house keeps its own.
    pub anchor: Vec3,
    /// From the anchor to the farthest base, in metres.
    pub reach_m: f32,
    /// Every finish but glass.
    pub facade: Facade,
    /// The glass of each house, in the order the houses came.
    pub windows: Vec<Windows>,
}

/// One house's glass around its own base. room.wesl reads the house's origin and
/// footprint per instance, so glass from two houses cannot share a mesh.
pub(crate) struct Windows {
    pub base: Vec3,
    pub size_mm: [u32; 3],
    pub glass: Facade,
}

fn cell(base: Vec3) -> [i32; 2] {
    (base.xz() / CELL_M).floor().as_ivec2().to_array()
}

pub(crate) fn blocks(houses: &[Building]) -> Vec<Block> {
    let mut cells = BTreeMap::<_, Vec<_>>::new();
    for house in houses {
        let base = Vec3::from_array(house.base.metres());
        cells.entry(cell(base)).or_default().push((base, house));
    }
    cells.into_values().map(|homes| block(&homes)).collect()
}

fn block(homes: &[(Vec3, &Building)]) -> Block {
    let bases = || homes.iter().map(|&(base, _)| base);
    let low = bases().fold(Vec3::INFINITY, Vec3::min);
    let high = bases().fold(Vec3::NEG_INFINITY, Vec3::max);
    let anchor = low.midpoint(high);
    let mut near = Vec::new();
    let mut far = Vec::new();
    let mut windows = Vec::with_capacity(homes.len());
    for &(base, house) in homes {
        let shift = base - anchor;
        let facade = Facade::build(house);
        let [near_glass, far_glass] =
            [(&mut near, facade.near), (&mut far, facade.far)].map(|(all, parts)| {
                let (glass, solid): (Vec<_>, Vec<_>) = parts
                    .into_iter()
                    .partition(|part| part.finish == Finish::Glass);
                all.extend(solid.into_iter().map(|mut part| {
                    part.mesh.translate_by(shift);
                    part.min_y_m += shift.y;
                    part
                }));
                glass
            });
        windows.push(Windows {
            base,
            size_mm: house.size_mm,
            glass: Facade {
                near: near_glass,
                far: far_glass,
            },
        });
    }
    Block {
        anchor,
        reach_m: bases().map(|base| base.distance(anchor)).fold(0., f32::max),
        facade: Facade {
            near: batch(near.iter()),
            far: batch(far.iter()),
        },
        windows,
    }
}

// Silhouette and large colour blocks. Everything else is under a few pixels
// beyond the LOD switch.
const DISTANT: [&str; 25] = [
    "wall",
    "plinth",
    "quoins",
    "corner posts",
    "string course",
    "cornice",
    "eave plate",
    "roof",
    "gable",
    "gablet",
    "ridge",
    "finials",
    "chimney",
    "chimney pots",
    "stepped parapet",
    "gable coping",
    "cornice returns",
    "shopfronts",
    "steps",
    "door",
    "porch hood",
    "shutters",
    "window panes",
    "oriel",
    "balcony deck",
];

pub(crate) fn batch<'a>(parts: impl Iterator<Item = &'a Part> + Clone) -> Vec<Part> {
    Finish::ALL
        .into_iter()
        .filter_map(|finish| {
            let mut parts = parts.clone().filter(|part| part.finish == finish);
            let first = parts.next()?;
            let mut merged = Part {
                name: finish.name(),
                finish,
                mesh: first.mesh.clone(),
                min_y_m: first.min_y_m,
            };
            for part in parts {
                merged
                    .mesh
                    .merge(&part.mesh)
                    .expect("facade parts share one vertex layout");
                merged.min_y_m = merged.min_y_m.min(part.min_y_m);
            }
            Some(merged)
        })
        .collect()
}

pub(crate) const WOOD: u32 = 0x4c3a32;
pub(crate) const TRIM: u32 = 0xb8935a;
const AMBER: u32 = 0xffc35d;
pub(crate) const BRICK: u32 = 0x8f5647;
const LEAF: u32 = 0x4f6f4a;
const SHUTTER: u32 = 0x2f5552;
const SHUTTER_PANEL: u32 = 0x3d6864;
const TILE: u32 = 0x34505c;
pub(crate) const SLATE: u32 = 0x44474f;
const SLATES: [u32; 3] = [SLATE, 0x4d5058, 0x3b3e47];
pub(crate) const FASCIA: u32 = 0x4f3f3c;
pub(crate) const GABLE: u32 = 0xcdb894;
pub(crate) const IRON: u32 = 0x2f3036;
const TERRACOTTA: u32 = 0x9a5f4a;
pub(crate) const PLASTERS: [u32; 3] = [0xcfc0a3, 0xc4b8a6, 0xbfb69b];
pub(crate) const STONES: [u32; 3] = [0xa9a5a0, 0x9f9da0, 0xb0a89b];
const ROOM: u32 = 0x8a5a4e;
pub(crate) const CURTAINS: [u32; 3] = [0x7a3d4a, 0x35595f, 0x5a4a6b];

/// The roof reaches this far past the walls. Nothing else may project further.
pub(crate) const EAVE_M: f32 = 0.625;
/// Normalized roof profile from right eave to ridge to left eave: `(x / span_x, (y - h) / (peak - h))`.
pub(crate) const ROOF_PROFILE_UPPER: [(f32, f32); 5] =
    [(0.5, 0.), (0.31, 0.24), (0., 1.), (-0.31, 0.24), (-0.5, 0.)];
/// Roof deck thickness as a fraction of the roof rise `peak - h`.
pub(crate) const ROOF_SLAB_RATIO: f32 = 0.11;
/// Horizontal projection of the overhanging slate-tile eave and gable verge past the fascia.
pub(crate) const ROOF_EAVE_SLATE_OVERHANG_M: f32 = 0.045;
/// Vertical drip-edge thickness of the overhanging eave and verge slate course.
pub(crate) const ROOF_EAVE_SLATE_THICKNESS_M: f32 = 0.042;
/// Half-width of the pitched entry porch hood along X.
pub(crate) const PORCH_HOOD_HALF_WIDTH_M: f32 = 0.9;
/// Outward projection of the pitched entry porch hood past the front wall along +Z.
pub(crate) const PORCH_HOOD_DEPTH_M: f32 = 0.755;
/// Underside elevation of the porch hood above the house base.
pub(crate) const PORCH_HOOD_BASE_Y_M: f32 = 2.14;
/// Front eave lip elevation of the porch hood above the house base.
pub(crate) const PORCH_HOOD_EAVE_Y_M: f32 = 2.22;
/// Wall-side ridge elevation of the porch hood above the house base.
pub(crate) const PORCH_HOOD_PEAK_Y_M: f32 = 2.46;
/// Depth of the masonry wall skin and recessed window reveals.
pub(crate) const WINDOW_RECESS_M: f32 = 0.40;
/// The sash frame covers this much of each opening's edge.
pub(crate) const PANE_GROW_M: f32 = -0.05;
/// Depth of the recessed Victorian entry door reveal behind the front wall plane.
pub(crate) const DOOR_RECESS_M: f32 = 0.24;
pub(crate) const DOOR_OPENING_HALF_M: f32 = 0.54;
pub(crate) const DOOR_OPENING_TOP_M: f32 = 2.04;
pub(crate) const DOOR_ARCH_RISE_M: f32 = 0.22;
/// The fanlight's glass stops this far inside the door arch.
pub(crate) const FANLIGHT_GROW_M: f32 = -0.065;
/// Centre of the porch lantern's glass: metres from the door's centre line, above
/// the house's base and out from the front wall.
pub(crate) const PORCH_LAMP_M: [f32; 3] = [0.84, 1.73, 0.54];
pub(crate) const PORCH_LAMP_SIZE_M: [f32; 3] = [0.22, 0.31, 0.22];
const WINDOW_SASH_Z_M: f32 = -0.14;
pub(crate) const STEP_TOP_M: f32 = 0.26;
/// Height the stone door threshold rises proud of `STEP_TOP_M` / `PLINTH_TOP_M`
/// so the portal floor never z-fights with the wall fill, plinth top or top step.
const DOOR_THRESHOLD_PROUD_M: f32 = 0.008;
const PLINTH_LEDGE_M: f32 = 0.14;
const PLINTH_TOP_M: f32 = 0.26;
/// Walls at least this tall get a second storey above the string course.
const TWO_STOREY_M: f32 = 4.3;
/// Height of the string course. Forges are brick below it and plaster above.
pub(crate) const STRING_M: f32 = 2.4;
const CORNICE_DROP_M: f32 = 0.355;
const ARC_SEGMENTS: usize = 8;
const ORIEL_M: f32 = 0.45;
/// Plan of the oriel's body: half-width at the wall, half-width at the front, depth.
pub(crate) const ORIEL_BODY_M: [f32; 3] = [0.59, 0.36, ORIEL_M - 0.03];
/// Underside of the oriel's full-width slab. Stepped corbels hang below it.
pub(crate) const ORIEL_FOOT_M: f32 = 2.7;
/// The oriel's body stops this far below the eave.
pub(crate) const ORIEL_HEAD_GAP_M: f32 = 0.1;
/// Half-width of the oriel's front light.
pub(crate) const ORIEL_LIGHT_HALF_M: f32 = 0.28;
/// A canted light runs between these `[x, z]` points, from the wall to the front post.
pub(crate) const ORIEL_CANT_M: [[f32; 2]; 2] = [[-0.575, 0.02], [-0.345, 0.4]];
/// Part of that run that holds glass.
pub(crate) const ORIEL_CANT_GLASS: [f32; 2] = [0.06, 0.94];
pub(crate) const DECK_TOP_M: f32 = 2.6;
pub(crate) const DECK_THICKNESS_M: f32 = 0.1;
pub(crate) const BALCONY_M: f32 = 0.6;
/// Half-width of the balcony's rail. The deck reaches [`DECK_LIP_M`] past it.
pub(crate) const BALCONY_HALF_M: f32 = 0.64;
pub(crate) const DECK_LIP_M: f32 = 0.01;
pub(crate) const RAIL_POST_M: f32 = 0.03;
pub(crate) const RAIL_M: f32 = 0.95;
const BALUSTER_PITCH_M: f32 = 0.11;
/// Depth of a raised gable end behind the pediment plane, inside the attic solid.
const GABLE_END_M: [f32; 2] = [0.14, 0.46];
/// How far raised roof pieces sink into the roof slab.
const ROOF_SEAT_M: f32 = 0.06;
/// Chimney centres sit this fraction of the house width from the ridge.
const STACK_X_RATIO: f32 = 0.26;
/// Chimney centres sit this fraction of the house depth behind the middle.
const STACK_Z_RATIO: f32 = 0.2;
/// Rise of a gable-end chimney's brickwork above the ridge.
const STACK_RISE_M: f32 = 0.6;
/// How far a chimney pot's mouth sits below its rim.
const MOUTH_DEPTH_M: f32 = 0.06;
/// Inner radius of the collar around that mouth.
const MOUTH_RADIUS_M: f32 = 0.068;
const DOWNPIPE_RADIUS_M: f32 = 0.045;
/// Pipe centre in front of the side wall. The plinth ledge covers its foot.
const DOWNPIPE_PROUD_M: f32 = 0.08;
/// Pipe centre in from the rear corner, clear of the quoins and the window.
const DOWNPIPE_INSET_M: f32 = 0.62;
const CRESTING_PITCH_M: f32 = 0.4;
/// Centre of each shutter leaf from the centre of its opening.
const SHUTTER_OFFSET_M: f32 = 0.666;
/// The tieback pivot from the opening's centre, outside the sill and flower box.
const TIEBACK_OFFSET_M: f32 = 0.68;
/// The tieback pivot below the foot of its leaf.
const TIEBACK_DROP_M: f32 = 0.03;
/// Back and front of the tieback tongue, clear of the leaf's face at 0.10 m.
const TIEBACK_Z_M: [f32; 2] = [0.104, 0.112];
/// The curled tongue about its pivot, latched: x away from the window, y up.
/// The first point sees every other one, so the outline fans from it.
const TIEBACK_TONGUE_M: [[f32; 2]; 7] = [
    [0.006, 0.036],
    [0.016, 0.040],
    [0.018, 0.046],
    [0.012, 0.048],
    [-0.006, 0.044],
    [-0.006, -0.006],
    [0.006, -0.006],
];
/// Largest radius of the forge's split-ring mark.
const MARK_RADIUS_M: f32 = 0.08;
/// Clear panel left around the mark.
const MARK_MARGIN_M: f32 = 0.012;
/// Boot scraper centre line from the door's, outside the 1.20 m walk.
const SCRAPER_X_M: f32 = 0.74;
/// Clear blade between the scraper's feet, along the tread.
const SCRAPER_SPAN_M: f32 = 0.11;
/// Width, height and depth of the cottage return flap's plate and hinge bar.
const RETURN_FLAP_M: [f32; 3] = [0.26, 0.084, 0.006];
const RETURN_FLAP_HINGE_M: [f32; 3] = [0.232, 0.012, 0.006];
/// Riser panels narrower than this carry no flap.
const RETURN_FLAP_PANEL_MIN_M: f32 = 0.3;
const BRIGHT_IRON: u32 = 0x9a9ca3;
const RESIDUE: u32 = 0x4b4036;
/// Pavement glass centre line from the door's, on the side away from the scraper.
const VAULT_X_M: f32 = 0.687;
/// Its centre in front of the wall, amid the bare part of the lowest tread.
const VAULT_Z_M: f32 = 0.745;
/// Square cell around each lens: two across the tread's end, four along it.
const LENS_PITCH_M: f32 = 0.062;
/// Circumradius of the eight-sided hole in the frame.
const LENS_RADIUS_M: f32 = 0.022;
/// Depth of the pocket cut in the stone for the frame.
const VAULT_DEPTH_M: f32 = 0.02;
/// Joint between the iron and the stone, so no two faces share a plane.
const VAULT_JOINT_M: f32 = 0.001;
/// How close a cell edge must come to the insert's outline to be part of it.
const TOLERANCE_JOIN_M: f32 = 1e-4;
const LENS_GLASS: u32 = 0xb9c4bd;

// Stable across builds and platforms, unlike the standard hasher.
fn variant(id: LotId) -> u64 {
    [
        id.region.seed,
        id.region.x as u64,
        id.region.z as u64,
        u64::from(id.slot),
    ]
    .into_iter()
    .fold(0x9e37_79b9_7f4a_7c15, |hash, word| {
        let mixed = (hash ^ word).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed ^ (mixed >> 29)
    })
}

// Reduce before narrowing so 32-bit and 64-bit builds pick the same entry.
fn choose<T: Copy>(options: [T; 3], seed: u64, shift: u32) -> T {
    options[((seed >> shift) % options.len() as u64) as usize]
}

/// Extrudes a counter-clockwise XY outline from `z[0]` to `z[1]`.
/// `tint` picks a colour from the untransformed face normal.
pub(crate) fn extrude(
    brush: &mut Brush,
    outline: &[Vec2],
    caps: &[[usize; 3]],
    z: [f32; 2],
    pose: Transform,
    tint: impl Fn(Vec3) -> u32,
) {
    let mut face = |points: [Vec3; 3]| {
        let [a, b, c] = points;
        let color = tint((b - a).cross(c - a).normalize());
        brush.triangle(points.map(|p| pose.transform_point(p)), color);
    };
    let [back, front] = z;
    for (i, a) in outline.iter().enumerate() {
        let b = outline[(i + 1) % outline.len()];
        let [a0, b0, b1, a1] = [
            a.extend(back),
            b.extend(back),
            b.extend(front),
            a.extend(front),
        ];
        face([a0, b0, b1]);
        face([a0, b1, a1]);
    }
    for &[i, j, k] in caps {
        face([i, j, k].map(|n| outline[n].extend(front)));
        face([k, j, i].map(|n| outline[n].extend(back)));
    }
}

/// Caps for an outline that is star-shaped around its first point.
pub(crate) fn fan(points: usize) -> Vec<[usize; 3]> {
    (1..points - 1).map(|i| [0, i, i + 1]).collect()
}

/// Closes the strip between two left-to-right polylines of equal length.
fn strip(
    brush: &mut Brush,
    upper: &[Vec2],
    lower: &[Vec2],
    z: [f32; 2],
    pose: Transform,
    rgb: u32,
) {
    let n = upper.len();
    let outline: Vec<Vec2> = upper.iter().rev().chain(lower).copied().collect();
    let caps: Vec<_> = (0..n - 1)
        .flat_map(|i| [[n + i, n + i + 1, n - 2 - i], [n + i, n - 2 - i, n - 1 - i]])
        .collect();
    extrude(brush, &outline, &caps, z, pose, |_| rgb);
}

/// Extrudes a plan of (x, outward) points, clockwise from above-left, between heights.
fn prism(brush: &mut Brush, plan: &[Vec2], y: [f32; 2], pose: Transform, rgb: u32) {
    let outline: Vec<Vec2> = plan.iter().map(|p| Vec2::new(p.x, -p.y)).collect();
    let upright = pose * Transform::from_rotation(Quat::from_rotation_x(-FRAC_PI_2));
    extrude(brush, &outline, &fan(outline.len()), y, upright, |_| rgb);
}

/// Turns a (radius, height) profile that starts and ends on the axis.
pub(crate) fn lathe(brush: &mut Brush, profile: &[(f32, f32)], at: Vec3, rgb: u32) {
    turned(brush, profile, at, rgb, 6);
}

/// `lathe` with a chosen number of sides, for pieces seen up close.
pub(crate) fn turned(brush: &mut Brush, profile: &[(f32, f32)], at: Vec3, rgb: u32, sides: usize) {
    let point = |(radius, y): (f32, f32), side: usize| {
        let (sin, cos) = (TAU * (side % sides) as f32 / sides as f32).sin_cos();
        at + Vec3::new(radius * sin, y, radius * cos)
    };
    for ring in profile.windows(2) {
        for side in 0..sides {
            let [a, b] = [side, side + 1].map(|side| point(ring[0], side));
            let [d, c] = [side, side + 1].map(|side| point(ring[1], side));
            if ring[0].0 > 0. {
                brush.triangle([a, b, c], rgb);
            }
            if ring[1].0 > 0. {
                brush.triangle([a, c, d], rgb);
            }
        }
    }
}

pub(crate) fn cuboid(brush: &mut Brush, pose: Transform, size: Vec3, rgb: u32) {
    let Vec3 { x, y, z } = size / 2.;
    let outline = [
        Vec2::new(-x, -y),
        Vec2::new(x, -y),
        Vec2::new(x, y),
        Vec2::new(-x, y),
    ];
    extrude(brush, &outline, &fan(4), [-z, z], pose, |_| rgb);
}

#[derive(Default)]
pub(crate) struct Kit(pub Vec<Part>);

impl Kit {
    pub(crate) fn add(&mut self, name: &'static str, finish: Finish, mut mesh: Mesh) {
        clad(&mut mesh, finish == Finish::Timber);
        let min_y_m = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .and_then(|values| values.as_float3())
            .expect("facade meshes carry positions")
            .iter()
            .fold(f32::INFINITY, |low, p| low.min(p[1]));
        self.0.push(Part {
            name,
            finish,
            mesh,
            min_y_m,
        });
    }

    pub(crate) fn shape(
        &mut self,
        name: &'static str,
        finish: Finish,
        draw: impl FnOnce(&mut Brush),
    ) {
        let mut brush = Brush::default();
        draw(&mut brush);
        self.add(name, finish, brush.finish());
    }

    /// A box placed in wall-local metres.
    pub(crate) fn solid(
        &mut self,
        (name, finish, rgb): (&'static str, Finish, u32),
        wall: Transform,
        at: [f32; 3],
        size: [f32; 3],
    ) {
        let pose = wall * Transform::from_translation(at.into());
        self.shape(name, finish, |brush| cuboid(brush, pose, size.into(), rgb));
    }

    pub(crate) fn block(
        &mut self,
        name: &'static str,
        finish: Finish,
        rgb: u32,
        at: Vec3,
        size: Vec3,
    ) {
        let mut brush = Brush::default();
        cuboid(&mut brush, Transform::from_translation(at), size, rgb);
        self.add(name, finish, brush.finish());
    }

    /// A course wrapping all four walls from `y[0]` to `y[1]`.
    fn band(
        &mut self,
        (name, finish, rgb): (&'static str, Finish, u32),
        walls: Vec2,
        proud: f32,
        y: [f32; 2],
    ) {
        self.block(
            name,
            finish,
            rgb,
            Vec3::Y * (y[0] + y[1]) / 2.,
            Vec3::new(walls.x + 2. * proud, y[1] - y[0], walls.y + 2. * proud),
        );
    }
}

/// The roofline and upper-bay dressing of a house, picked from its lot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Profile {
    /// Potted chimney stacks, with iron cresting on the bay.
    Stacks,
    /// Stone-capped steps up both gable ends.
    Parapet,
    /// Raking stone coping on deep cornice returns with corner urns.
    Returns,
}

impl Profile {
    const ALL: [Self; 3] = [Self::Stacks, Self::Parapet, Self::Returns];

    fn of(seed: u64) -> Self {
        choose(Self::ALL, seed, 40)
    }

    /// Finial foot as height above the ridge and distance past the end wall.
    fn finial_foot(self) -> [f32; 2] {
        match self {
            Self::Stacks => [0.08, 0.5],
            Self::Parapet | Self::Returns => [0.4, 0.3],
        }
    }
}

fn is_roof(layer: &str) -> bool {
    matches!(layer, "thatched_gable" | "tile_roof")
}

/// An arched opening in wall-local metres: x along the wall, y up, z outward.
#[derive(Clone, Copy)]
struct Opening {
    x: f32,
    half: f32,
    sill: f32,
    top: f32,
    arch_rise: Option<f32>,
}

impl Opening {
    fn rise(self) -> f32 {
        self.arch_rise
            .unwrap_or(self.half)
            .min(0.45 * (self.top - self.sill))
    }

    fn spring(self) -> f32 {
        self.top - self.rise()
    }

    /// Arch points from left to right, moved outward by `grow`.
    fn arc(self, grow: f32) -> [Vec2; ARC_SEGMENTS + 1] {
        std::array::from_fn(|i| {
            let (sin, cos) = (PI * i as f32 / ARC_SEGMENTS as f32).sin_cos();
            Vec2::new(
                self.x - (self.half + grow) * cos,
                self.spring() + (self.rise() + grow) * sin,
            )
        })
    }

    /// The arch with both jambs carried down to the sill.
    fn outline(self, grow: f32) -> Vec<Vec2> {
        let reach = self.half + grow;
        let foot = |side: f32| Vec2::new(self.x + side * reach, self.sill);
        [foot(-1.)]
            .into_iter()
            .chain(self.arc(grow))
            .chain([foot(1.)])
            .collect()
    }
}

fn door_opening() -> Opening {
    Opening {
        x: 0.,
        half: DOOR_OPENING_HALF_M,
        sill: STEP_TOP_M,
        top: DOOR_OPENING_TOP_M,
        arch_rise: Some(DOOR_ARCH_RISE_M),
    }
}

pub(crate) fn wall_height(building: &Building) -> f32 {
    building
        .layers
        .iter()
        .filter(|layer| !is_roof(&layer.mesh))
        .map(|layer| layer.height_mm as f32 / 1000.)
        .sum()
}

pub(crate) fn two_storeys(building: &Building) -> bool {
    building.kind == BuildingKind::Forge || wall_height(building) >= TWO_STOREY_M
}

/// The openings glazed in the plane of the front wall (+Z). The projecting
/// oriel is not among them.
struct Front {
    window_x: f32,
    /// The ground-floor pair.
    ground: [Opening; 2],
    /// The upper window and the balcony door of a two-storey house.
    upper: Option<[Opening; 2]>,
    /// Which side of the upper storey the oriel takes.
    oriel_side: f32,
}

/// An upper window centred at `x`, under the cornice of walls `h` tall.
fn high(h: f32, x: f32, half: f32) -> Opening {
    // Keystones end 0.03 m below the cornice. Taller walls centre the window.
    let head_room = h - CORNICE_DROP_M - 0.2 - 2.9;
    let sill = 2.9 + (head_room - 1.8).max(0.) / 2.;
    Opening {
        x,
        half,
        sill,
        top: sill + head_room.min(1.8),
        arch_rise: None,
    }
}

fn front_openings(building: &Building) -> Front {
    let w = building.size_mm[0] as f32 / 1000.;
    // Shutters reach 0.791 m from a window's centre. Keep them off the quoins.
    let window_x = (w * 0.31).min(w / 2. - 1.045);
    let h = wall_height(building);
    let oriel_side = choose([1., -1., 1.], variant(building.id), 24);
    let ground = [-window_x, window_x].map(|x| Opening {
        x,
        half: 0.43,
        sill: 0.96,
        top: 2.06,
        arch_rise: None,
    });
    let upper = two_storeys(building).then(|| {
        let french = Opening {
            x: 0.,
            half: 0.4,
            sill: DECK_TOP_M,
            top: high(h, 0., 0.4).top.min(DECK_TOP_M + 2.1),
            arch_rise: None,
        };
        [high(h, -oriel_side * window_x, 0.43), french]
    });
    Front {
        window_x,
        ground,
        upper,
        oriel_side,
    }
}

/// Bounds `(min_x, min_y, max_x, max_y)` of the glass in the front wall, in metres
/// from the house's base. Unused slots are zero.
pub(crate) fn front_panes(building: &Building) -> [[f32; 4]; 4] {
    let front = front_openings(building);
    let mut panes = [[0.; 4]; 4];
    let openings = front
        .ground
        .into_iter()
        .chain(front.upper.into_iter().flatten());
    for (pane, opening) in panes.iter_mut().zip(openings) {
        let glass = glass(opening).outline(PANE_GROW_M);
        let low = glass.iter().copied().fold(Vec2::INFINITY, Vec2::min);
        let high = glass.iter().copied().fold(Vec2::NEG_INFINITY, Vec2::max);
        *pane = [low.x, low.y, high.x, high.y];
    }
    panes
}

/// The part of `opening` that holds glass, before [`PANE_GROW_M`].
fn glass(opening: Opening) -> Opening {
    Opening {
        sill: opening.sill + 0.06,
        ..opening
    }
}

#[cfg(test)]
pub(crate) fn pieces(building: &Building) -> Vec<Part> {
    assemble(building).0
}

/// The near set's parts, and on a forge the uncut lowest tread for the far set.
fn assemble(building: &Building) -> (Vec<Part>, Option<Part>) {
    use Finish::*;
    let [w, peak, d] = building.size_mm.map(|mm| mm as f32 / 1000.);
    let walls = Vec2::new(w, d);
    let seed = variant(building.id);
    let stone = choose(STONES, seed, 8);
    let profile = Profile::of(seed);
    let forge = building.kind == BuildingKind::Forge;
    let two = two_storeys(building);
    let h = wall_height(building);
    let cornice = h - CORNICE_DROP_M;
    let mut kit = Kit::default();

    let openings = front_openings(building);
    let Front {
        window_x,
        oriel_side,
        ..
    } = openings;
    let front = Transform::from_xyz(0., 0., d / 2.);
    let low = |x, half| Opening {
        x,
        half,
        sill: 0.96,
        top: 2.06,
        arch_rise: None,
    };

    let plaster = (Plaster, choose(PLASTERS, seed, 16));
    let ground = if forge { (Brick, BRICK) } else { plaster };
    let portal = door_opening();
    shell(
        &mut kit,
        walls,
        [0., if two { STRING_M } else { h }],
        ground,
        &[openings.ground[0], portal, openings.ground[1]],
        low(0., 0.62),
    );
    for opening in openings.ground {
        window(&mut kit, front, opening, stone, seed);
        shutters(&mut kit, front, opening);
        flowers(&mut kit, front, opening.x);
    }
    for wall in sides(w) {
        window(&mut kit, wall, low(0., 0.62), stone, seed >> 3);
    }
    if let Some([plain, french]) = openings.upper {
        let mut wall_openings = [plain, french];
        wall_openings.sort_by(|a, b| a.x.total_cmp(&b.x));
        shell(
            &mut kit,
            walls,
            [STRING_M, h],
            plaster,
            &wall_openings,
            high(h, 0., 0.62),
        );
        window(&mut kit, front, plain, stone, seed >> 5);
        shutters(&mut kit, front, plain);
        for wall in sides(w) {
            window(&mut kit, wall, high(h, 0., 0.62), stone, seed >> 7);
        }
        kit.band(
            ("string course", Stone, stone),
            walls,
            0.1,
            [STRING_M - 0.06, STRING_M + 0.06],
        );
        let bay = front * Transform::from_xyz(oriel_side * window_x, 0., 0.);
        let light = high(h, 0., ORIEL_LIGHT_HALF_M);
        oriel(&mut kit, bay, light, h, stone, seed);
        bay_crown(&mut kit, bay, light.top + 0.13, stone, profile);
        balcony(&mut kit, front, french, stone, seed);
    } else {
        kit.band(("belts", Timber, WOOD), walls, 0.03, [2.39, 2.55]);
        for sign in [-1., 1.] {
            let pose = Transform::from_xyz(sign * (w / 2. - 0.45), h - 0.54, d / 2. + 0.038)
                .with_rotation(Quat::from_rotation_z(sign * 0.82));
            kit.solid(("braces", Timber, WOOD), pose, [0.; 3], [0.13, 1.04, 0.083]);
        }
    }

    kit.band(
        ("plinth", Stone, stone),
        walls,
        0.13,
        [-1.74, PLINTH_LEDGE_M],
    );
    kit.band(
        ("plinth", Stone, stone),
        walls,
        0.07,
        [PLINTH_LEDGE_M, PLINTH_TOP_M],
    );
    // Two stone courses step out to carry the timber eave plate.
    kit.band(
        ("cornice", Stone, stone),
        walls,
        0.12,
        [cornice, cornice + 0.08],
    );
    kit.band(
        ("cornice", Stone, stone),
        walls,
        0.24,
        [cornice + 0.08, cornice + 0.16],
    );
    kit.band(
        ("eave plate", Timber, WOOD),
        walls,
        0.39,
        [h - 0.195, h + 0.035],
    );
    for (x, z) in corners() {
        kit.block(
            "corner posts",
            Timber,
            WOOD,
            Vec3::new(x * (w / 2. - 0.09), h / 2., z * d / 2.),
            Vec3::new(0.23, h, 0.21),
        );
    }
    let reach = (w / 2. - window_x - 0.8).min(0.42);
    kit.add(
        "quoins",
        Stone,
        quoins(walls, reach, [PLINTH_LEDGE_M, cornice], seed),
    );
    shopfronts(&mut kit, front, window_x, forge);
    downpipes(&mut kit, walls, cornice);
    roof(&mut kit, walls, [h, peak], !two, profile);
    let rise = [h, peak];
    pediment_trim(&mut kit, walls, rise, stone, profile);
    match profile {
        Profile::Stacks => {
            // The forge keeps its flue on the right, so only the left is free.
            let sides: &[f32] = if forge { &[-1.] } else { &[-1., 1.] };
            for side in sides {
                stack(&mut kit, walls, rise, *side, ground, stone);
            }
        }
        Profile::Parapet => stepped_parapet(&mut kit, walls, rise, ground, stone),
        Profile::Returns => cornice_returns(&mut kit, walls, rise, stone),
    }
    let plain_tread = door(&mut kit, front, portal, forge, stone, seed);
    if forge {
        let stack = Vec3::new(w * 0.28, h, -1.);
        for (finish, rgb, lift, size) in [
            (Brick, BRICK, 0.74, Vec3::new(0.85, 3.3, 0.85)),
            (Stone, stone, 2.4, Vec3::new(1.1, 0.29, 1.1)),
        ] {
            kit.block("chimney", finish, rgb, stack + Vec3::Y * lift, size);
        }
    }
    let upper = openings.upper.map(|[plain, _]| plain);
    for opening in openings.ground.into_iter().chain(upper) {
        tiebacks(&mut kit, front, opening);
    }
    (kit.0, plain_tread)
}

fn sides(w: f32) -> [Transform; 2] {
    [-1., 1.].map(|sign| {
        Transform::from_xyz(sign * w / 2., 0., 0.)
            .with_rotation(Quat::from_rotation_y(sign * FRAC_PI_2))
    })
}

/// Height of the roof surface at `x` from the ridge line.
pub(crate) fn roof_y(walls: Vec2, [h, peak]: [f32; 2], x: f32) -> f32 {
    let [(eave, _), (knee, knee_y), ..] = ROOF_PROFILE_UPPER;
    let x = (x / (walls.x + 2. * EAVE_M)).abs();
    let y = if x < knee {
        1. - x / knee * (1. - knee_y)
    } else {
        knee_y * (eave - x) / (eave - knee)
    };
    h + y * (peak - h)
}

/// A chimney rising through the slope on one side of the ridge.
fn stack(
    kit: &mut Kit,
    walls: Vec2,
    [h, peak]: [f32; 2],
    side: f32,
    (finish, rgb): (Finish, u32),
    stone: u32,
) {
    use Finish::Stone;
    const POT_PITCH_M: f32 = 0.27;
    let at = Vec3::new(side * STACK_X_RATIO * walls.x, 0., -STACK_Z_RATIO * walls.y);
    let top = peak + STACK_RISE_M;
    for (finish, rgb, y, size) in [
        // The foot stands inside the attic solid.
        (finish, rgb, [h, top], [0.52, 0.86]),
        (Stone, stone, [peak + 0.08, peak + 0.16], [0.6, 0.94]),
        (Stone, stone, [top - 0.02, top + 0.08], [0.64, 0.98]),
        (Stone, stone, [top + 0.08, top + 0.17], [0.74, 1.08]),
    ] {
        kit.block(
            "chimney",
            finish,
            rgb,
            at + Vec3::Y * (y[0] + y[1]) / 2.,
            Vec3::new(size[0], y[1] - y[0], size[1]),
        );
    }
    for i in -1..=1 {
        let foot = at + Vec3::new(0., top + 0.16, i as f32 * POT_PITCH_M);
        // The middle pot is taller.
        let tall = if i == 0 { 0.46 } else { 0.34 };
        kit.shape("chimney pots", Stone, |brush| {
            lathe(
                brush,
                &[
                    (0., 0.),
                    (0.115, 0.),
                    (0.085, 0.08),
                    (0.075, tall - 0.08),
                    (0.105, tall - 0.05),
                    (0.1, tall),
                    (0., tall),
                ],
                foot,
                TERRACOTTA,
            );
        });
        // A collar seated just inside the pot raises a rim around its cap, so the
        // cap reads as a sunken mouth. It stays out of the far mesh.
        let (seat, rim) = (tall - 0.02, tall + MOUTH_DEPTH_M);
        kit.shape("chimney mouths", Stone, |brush| {
            turned(
                brush,
                &[
                    (MOUTH_RADIUS_M, seat),
                    (0.098, seat),
                    (0.095, rim),
                    (MOUTH_RADIUS_M, rim),
                    (MOUTH_RADIUS_M, seat),
                ],
                foot,
                TERRACOTTA,
                6,
            );
        });
    }
}

/// Stone-capped steps that climb both gable ends and finish above the ridge.
fn stepped_parapet(
    kit: &mut Kit,
    walls: Vec2,
    rise: [f32; 2],
    (finish, rgb): (Finish, u32),
    stone: u32,
) {
    /// Step edges from the eave inward, as fractions of the roof span.
    const EDGES: [f32; 5] = [0.46, 0.36, 0.26, 0.16, 0.07];
    const STEP_M: f32 = 0.14;
    const CAP_M: f32 = 0.07;
    const CAP_PROUD_M: f32 = 0.04;
    let span = walls.x + 2. * EAVE_M;
    let surface = |edge: f32| roof_y(walls, rise, edge * span);
    let [back, front] = GABLE_END_M.map(|z| walls.y / 2. + z);
    let (mid, depth) = ((back + front) / 2., front - back);
    for end in [-1., 1.] {
        let mut step = |x: [f32; 2], y: [f32; 2], cap: [f32; 2]| {
            for (finish, rgb, x, y, depth) in [
                (finish, rgb, x, y, depth),
                (
                    Finish::Stone,
                    stone,
                    cap,
                    [y[1], y[1] + CAP_M],
                    depth + 2. * CAP_PROUD_M,
                ),
            ] {
                kit.block(
                    "stepped parapet",
                    finish,
                    rgb,
                    Vec3::new((x[0] + x[1]) / 2., (y[0] + y[1]) / 2., end * mid),
                    Vec3::new(x[1] - x[0], y[1] - y[0], depth),
                );
            }
        };
        for edges in EDGES.windows(2) {
            let y = [surface(edges[0]) - ROOF_SEAT_M, surface(edges[1]) + STEP_M];
            let [outer, inner] = [edges[0] * span, edges[1] * span];
            step([inner, outer], y, [inner, outer + CAP_PROUD_M]);
            step([-outer, -inner], y, [-outer - CAP_PROUD_M, -inner]);
        }
        let half = EDGES[4] * span;
        // The finial foot sinks into this cap.
        let top = rise[1] + 0.35;
        let reach = half + CAP_PROUD_M;
        step(
            [-half, half],
            [surface(EDGES[4]) - ROOF_SEAT_M, top],
            [-reach, reach],
        );
    }
}

/// A raking stone coping on each gable, carried on deep corner entablatures.
fn cornice_returns(kit: &mut Kit, walls: Vec2, rise: [f32; 2], stone: u32) {
    use Finish::Stone;
    /// Coping foot and corner pedestal centre, as a fraction of the roof span.
    const FOOT: f32 = 0.455;
    const COPING_M: f32 = 0.17;
    const RETURN_M: f32 = 0.36;
    const PEDESTAL_M: f32 = 0.3;
    let half = walls / 2.;
    let [h, peak] = rise;
    let cornice = h - CORNICE_DROP_M;
    let span = walls.x + 2. * EAVE_M;
    let knee = ROOF_PROFILE_UPPER[1].0;
    let slope =
        [-FOOT, -knee, 0., knee, FOOT].map(|x| Vec2::new(x * span, roof_y(walls, rise, x * span)));
    let [back, front] = GABLE_END_M.map(|z| half.y + z);
    let mid = (back + front) / 2.;
    for z in [[-front, -back], [back, front]] {
        kit.shape("gable coping", Stone, |brush| {
            strip(
                brush,
                &slope.map(|p| p + Vec2::Y * COPING_M),
                &slope.map(|p| p - Vec2::Y * ROOF_SEAT_M / 2.),
                z,
                Transform::IDENTITY,
                stone,
            );
        });
        // The finial stands on this block.
        kit.block(
            "gable coping",
            Stone,
            stone,
            Vec3::new(0., peak + 0.23, (z[0] + z[1]) / 2.),
            Vec3::new(0.34, 0.4, 0.38),
        );
    }
    for (x, z) in corners() {
        // Each tier steps out under the soffit, and the top one enters the slab.
        for (reach, y) in [
            (0.3, [cornice - 0.05, cornice + 0.06]),
            (0.44, [cornice + 0.06, cornice + 0.15]),
            (0.57, [cornice + 0.15, cornice + 0.265]),
        ] {
            let size = RETURN_M + reach;
            let centre = half + Vec2::splat(reach - size / 2.);
            kit.block(
                "cornice returns",
                Stone,
                stone,
                Vec3::new(x * centre.x, (y[0] + y[1]) / 2., z * centre.y),
                Vec3::new(size, y[1] - y[0], size),
            );
        }
        let foot = roof_y(walls, rise, FOOT * span) - ROOF_SEAT_M;
        let at = Vec3::new(x * FOOT * span, foot, z * mid);
        kit.block(
            "cornice returns",
            Stone,
            stone,
            at + Vec3::Y * PEDESTAL_M / 2.,
            Vec3::new(0.29, PEDESTAL_M, 0.36),
        );
        kit.shape("cornice returns", Stone, |brush| {
            lathe(
                brush,
                &[
                    (0., 0.),
                    (0.08, 0.),
                    (0.04, 0.07),
                    (0.13, 0.2),
                    (0.13, 0.27),
                    (0.06, 0.34),
                    (0., 0.46),
                ],
                at + Vec3::Y * (PEDESTAL_M - 0.01),
                stone,
            );
        });
    }
}

/// The board above an oriel's light, dressed to match the roofline.
fn bay_crown(kit: &mut Kit, bay: Transform, foot: f32, stone: u32, profile: Profile) {
    use Finish::*;
    const NAME: &str = "bay crown";
    match profile {
        Profile::Stacks => {
            for y in [0.05, 0.19] {
                let at = [0., foot + y, 0.43];
                kit.solid((NAME, Iron, IRON), bay, at, [0.7, 0.03, 0.04]);
            }
            for i in -3..=3 {
                let at = [i as f32 * 0.1, foot + 0.13, 0.43];
                kit.solid((NAME, Iron, IRON), bay, at, [0.02, 0.2, 0.025]);
            }
        }
        Profile::Parapet => {
            for (i, width) in [0.68, 0.46, 0.24].into_iter().enumerate() {
                let at = [0., foot + 0.05 + 0.08 * i as f32, 0.43];
                kit.solid((NAME, Stone, stone), bay, at, [width, 0.08, 0.08]);
            }
        }
        Profile::Returns => {
            for (back, front, depth, y) in [(0.66, 0.42, 0.52, 0.), (0.7, 0.46, 0.59, 0.09)] {
                let plan =
                    [(-back, 0.), (-front, depth), (front, depth), (back, 0.)].map(Vec2::from);
                let y = [foot + y, foot + y + 0.09];
                kit.shape(NAME, Stone, |brush| prism(brush, &plan, y, bay, stone));
            }
        }
    }
}

/// A matched pair of ornaments in the street pediment, either side of the attic.
fn pediment_trim(kit: &mut Kit, walls: Vec2, [h, peak]: [f32; 2], stone: u32, profile: Profile) {
    use Finish::*;
    const NAME: &str = "pediment trim";
    let height = peak - h;
    for side in [-1., 1.] {
        let x = side * 0.15 * (walls.x + 2. * EAVE_M);
        let face = Transform::from_xyz(x, h + 0.24 * height, walls.y / 2. + 0.5);
        match profile {
            // The crossed irons of a wall tie.
            Profile::Stacks => {
                for (angle, z) in [(0.8, 0.01), (-0.8, 0.022)] {
                    let pose = face * Transform::from_rotation(Quat::from_rotation_z(angle));
                    let size = [0.4, 0.05, 0.04];
                    kit.solid((NAME, Iron, IRON), pose, [0., 0., z], size);
                }
            }
            Profile::Parapet => {
                for (i, width) in [0.36, 0.24, 0.12].into_iter().enumerate() {
                    let at = [0., 0.09 * (i as f32 - 1.), 0.02];
                    kit.solid((NAME, Stone, stone), face, at, [width, 0.09, 0.08]);
                }
            }
            Profile::Returns => {
                let disc: [Vec2; ARC_SEGMENTS] = std::array::from_fn(|i| {
                    Vec2::from_angle(TAU * i as f32 / ARC_SEGMENTS as f32) * 0.16
                });
                kit.shape(NAME, Stone, |brush| {
                    let caps = fan(disc.len());
                    extrude(brush, &disc, &caps, [-0.02, 0.05], face, |_| stone);
                });
                let boss = [0.1, 0.1, 0.08];
                kit.solid((NAME, Iron, TRIM), face, [0., 0., 0.04], boss);
            }
        }
    }
}

/// Each end of the sign board's iron strip stops this far short of the board.
const SIGN_STRIP_INSET_M: f32 = 0.04;
/// Half-width and half-height of the lozenge in the middle of each sign.
const SIGN_LOZENGE_M: Vec2 = Vec2::new(0.055, 0.034);
/// Bare board between a lozenge tip and the strip on each side of it.
const SIGN_LOZENGE_GAP_M: f32 = 0.008;
/// Length and half-height of the repair at the outer end of each sign.
const SIGN_REPAIR_M: f32 = 0.16;
const SIGN_REPAIR_HALF_M: f32 = 0.033;
/// Width of the wire repair's U and of the cut repair's web.
const SIGN_WIRE_M: f32 = 0.008;
const SIGN_WEB_M: f32 = 0.018;
/// How far the strip runs into a repair, so their ends never share a face.
const SIGN_JOINT_M: f32 = 0.004;

/// The iron on one sign board, `end` metres to each side of the bay centre.
/// The lozenge is the same on both bays. The outer end of the left sign is
/// repaired with a proud wire around a coloured field, and that of the right
/// sign with a broad web around a field cut below its face.
fn sign_ironwork(kit: &mut Kit, bay: Transform, side: f32, end: f32) {
    const NAME: &str = "shopfront trim";
    const Y_M: f32 = 2.282;
    let face = bay * Transform::from_xyz(0., Y_M, 0.);
    // Distances from the bay centre, positive toward the outer end.
    let tip = SIGN_LOZENGE_M.x + SIGN_LOZENGE_GAP_M;
    let repair = end - SIGN_REPAIR_M;
    let run = |kit: &mut Kit, rgb, [a, b]: [f32; 2], half_y: f32, [back, front]: [f32; 2]| {
        kit.solid(
            (NAME, Finish::Iron, rgb),
            face,
            [side * (a + b) / 2., 0., (back + front) / 2.],
            [b - a, 2. * half_y, front - back],
        );
    };
    for x in [[-end, -tip], [tip, repair + SIGN_JOINT_M]] {
        run(kit, TRIM, x, 0.015, [0.095, 0.125]);
    }
    let Vec2 { x, y } = SIGN_LOZENGE_M;
    let lozenge = [(-x, 0.), (0., -y), (x, 0.), (0., y)].map(Vec2::from);
    kit.shape(NAME, Finish::Iron, |brush| {
        extrude(brush, &lozenge, &fan(4), [0.1, 0.125], face, |_| TRIM);
    });

    let h = SIGN_REPAIR_HALF_M;
    if side < 0. {
        // Cloisonné: a U-shaped wire, open at the outer end.
        let w = SIGN_WIRE_M;
        let (open, closed) = (-end, -repair);
        let wire = [
            (open, -h),
            (closed, -h),
            (closed, h),
            (open, h),
            (open, h - w),
            (closed - w, h - w),
            (closed - w, w - h),
            (open, w - h),
        ]
        .map(Vec2::from);
        let caps = [
            [0, 1, 6],
            [0, 6, 7],
            [1, 2, 5],
            [1, 5, 6],
            [2, 3, 4],
            [2, 4, 5],
        ];
        kit.shape(NAME, Finish::Iron, |brush| {
            extrude(brush, &wire, &caps, [0.104, 0.124], face, |_| TRIM);
        });
        // The field stops short of the wire's two free ends.
        let field = [repair + 0.006, end - 0.016];
        run(kit, IRON, field, h - w + 0.002, [0.1, 0.117]);
    } else {
        // Champlevé: one web all round, with the field set back inside it.
        let [a, b] = [repair, end];
        let outer = [(a, -h), (b, -h), (b, h), (a, h)].map(Vec2::from);
        let (a, b, h_in) = (a + SIGN_WEB_M, b - SIGN_WEB_M, h - SIGN_WEB_M);
        let inner = [(a, -h_in), (b, -h_in), (b, h_in), (a, h_in)].map(Vec2::from);
        kit.shape(NAME, Finish::Iron, |brush| {
            rect_ring(brush, outer, inner, [0.097, 0.124], face, TRIM);
        });
        // The field closes the back, its edges buried in the web.
        let field = [a - 0.003, b + 0.003];
        run(kit, IRON, field, h_in + 0.003, [0.099, 0.112]);
    }
}

/// A closed rectangular ring between counter-clockwise XY corners, as one solid
/// with no seams across its faces.
fn rect_ring(
    brush: &mut Brush,
    outer: [Vec2; 4],
    inner: [Vec2; 4],
    [back, front]: [f32; 2],
    pose: Transform,
    rgb: u32,
) {
    let mut quad = |points: [Vec3; 4]| {
        let [a, b, c, d] = points.map(|p| pose.transform_point(p));
        brush.triangle([a, b, c], rgb);
        brush.triangle([a, c, d], rgb);
    };
    for i in 0..4 {
        let j = (i + 1) % 4;
        let [o0, o1, i0, i1] = [outer[i], outer[j], inner[i], inner[j]];
        quad([o0, o1, i1, i0].map(|p| p.extend(front)));
        quad([i0, i1, o1, o0].map(|p| p.extend(back)));
        // Walls face away from the web: the inner ones run the other way round.
        for (a, b) in [(o0, o1), (i1, i0)] {
            quad([
                a.extend(back),
                b.extend(back),
                b.extend(front),
                a.extend(front),
            ]);
        }
    }
}

/// A sign board over each street window and a panelled riser under it, on the
/// window's centre line. The width stops short of the porch hood.
fn shopfronts(kit: &mut Kit, front: Transform, window_x: f32, forge: bool) {
    use Finish::*;
    const NAME: &str = "shopfronts";
    // Near only, so the far mesh needs no iron batch.
    const IRONWORK: &str = "shopfront trim";
    const HOOD_GAP_M: f32 = 0.03;
    const SHUTTER_REACH_M: f32 = 0.791;
    let half = (window_x - PORCH_HOOD_HALF_WIDTH_M - HOOD_GAP_M).min(SHUTTER_REACH_M);
    for side in [-1., 1.] {
        let bay = front * Transform::from_xyz(side * window_x, 0., 0.);
        // Between the keystone and the string course.
        kit.solid(
            (NAME, Timber, SHUTTER),
            bay,
            [0., 2.282, 0.045],
            [2. * half, 0.094, 0.13],
        );
        sign_ironwork(kit, bay, side, half - SIGN_STRIP_INSET_M);
        kit.solid(
            (NAME, Timber, SHUTTER),
            bay,
            [0., 0.48, 0.015],
            [2. * half, 0.46, 0.07],
        );
        for x in [-0.5, 0.5] {
            kit.solid(
                (NAME, Timber, WOOD),
                bay,
                [x * half, 0.5, 0.05],
                [0.8 * half, 0.3, 0.03],
            );
        }
        kit.solid(
            (IRONWORK, Iron, IRON),
            bay,
            [0., 0.29, 0.055],
            [2. * half, 0.05, 0.03],
        );
        if !forge && side < 0. {
            // The left display bay gets a retaining lip above the raised panels.
            // Sink 2 mm into the riser face, leaving 28 mm proud.
            kit.solid(
                (IRONWORK, Iron, IRON),
                bay,
                [0., 0.68, 0.063],
                [2. * (half - 0.04), 0.024, 0.03],
            );
        }
        if !forge && side > 0. && 0.8 * half >= RETURN_FLAP_PANEL_MIN_M {
            return_flap(kit, bay * Transform::from_xyz(0.5 * half, 0.5, 0.065));
        }
    }
    if forge {
        // One mark, on the panel beside the door. Near only, like the ironwork.
        let bay = front * Transform::from_xyz(-window_x, 0.5, 0.);
        let radius = (0.4 * half - MARK_MARGIN_M).min(MARK_RADIUS_M);
        split_ring(kit, bay * Transform::from_xyz(0.5 * half, 0., 0.), radius);
    }
}

/// A closed flap for folded cases, on the face of a riser panel. The plate sinks
/// 1 mm into the panel, and its hinge bar 1 mm into the plate. Near only.
fn return_flap(kit: &mut Kit, face: Transform) {
    for (rgb, at, size) in [
        (IRON, [0., 0., 0.002], RETURN_FLAP_M),
        (BRIGHT_IRON, [0., 0.032, 0.007], RETURN_FLAP_HINGE_M),
    ] {
        kit.solid(("return flap", Finish::Iron, rgb), face, at, size);
    }
}

/// The forge's trade mark: a ring split at the top, standing 6 mm proud of a
/// panel face at z = 0.065 and seated 1 mm into it.
fn split_ring(kit: &mut Kit, centre: Transform, radius: f32) {
    const STEPS: usize = 14;
    const SPLIT: f32 = PI / 5.;
    // Clockwise from one lip of the split to the other, as `strip` reads it.
    let arc = |radius: f32| -> [Vec2; STEPS + 1] {
        std::array::from_fn(|i| {
            let turn = (TAU - SPLIT) * i as f32 / STEPS as f32;
            let (sin, cos) = (FRAC_PI_2 - SPLIT / 2. - turn).sin_cos();
            radius * Vec2::new(cos, sin)
        })
    };
    kit.shape("forge mark", Finish::Iron, |brush| {
        strip(
            brush,
            &arc(radius),
            &arc(0.68 * radius),
            [0.064, 0.071],
            centre,
            IRON,
        );
    });
}

/// The tieback's tongue turned `release` radians from latched, away from the
/// window on `side`.
fn tieback_tongue(brush: &mut Brush, pivot: Transform, side: f32, release: f32) {
    let turn = Vec2::from_angle(-release);
    let mut outline = TIEBACK_TONGUE_M.map(|p| {
        let p = turn.rotate(Vec2::from(p));
        Vec2::new(side * p.x, p.y)
    });
    if side < 0. {
        // Mirroring flips the winding. Keep the fan's first point.
        outline[1..].reverse();
    }
    extrude(
        brush,
        &outline,
        &fan(outline.len()),
        TIEBACK_Z_M,
        pivot,
        |_| IRON,
    );
}

/// Whether any triangle's bounds reach inside the box from `lo` to `hi`.
/// Merged courses such as the quoins span the house, so whole bounds cannot say.
fn enters(mesh: &Mesh, [lo, hi]: [Vec3; 2]) -> bool {
    mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        .and_then(|values| values.as_float3())
        .expect("facade meshes carry positions")
        .as_chunks::<3>()
        .0
        .iter()
        .any(|triangle| {
            let [a, b, c] = triangle.map(Vec3::from_array);
            a.min(b).min(c).cmplt(hi).all() && a.max(b).max(c).cmpgt(lo).all()
        })
}

/// A wrought-iron pivot and curled tongue under each open shutter leaf. A leaf
/// whose tongue has no room to swing gets neither.
fn tiebacks(kit: &mut Kit, wall: Transform, opening: Opening) {
    for side in [-1., 1.] {
        let at = Vec3::new(
            opening.x + side * TIEBACK_OFFSET_M,
            opening.sill - TIEBACK_DROP_M,
            0.,
        );
        let pivot = wall * Transform::from_translation(at);
        // Everything the pin and the swinging tongue pass through, off the wall.
        let reach = |x: f32, y: f32, z: f32| pivot.transform_point(Vec3::new(side * x, y, z));
        // Released, the tongue hangs 18 mm below the pivot.
        let a = reach(-0.01, -0.02, 0.001);
        let b = reach(0.052, 0.05, TIEBACK_Z_M[1] + 0.002);
        let [lo, hi] = [a.min(b), a.max(b)];
        let blocked = kit
            .0
            .iter()
            .filter(|part| part.name != "wall" && part.name != "shutters")
            .any(|part| enters(&part.mesh, [lo, hi]));
        if blocked {
            continue;
        }
        // The pin runs from inside the wall to a rivet head over the tongue.
        kit.solid(
            ("shutter pivots", Finish::Iron, IRON),
            pivot,
            [0., 0., 0.052],
            [0.016, 0.016, 0.124],
        );
        kit.shape("shutter tiebacks", Finish::Iron, |brush| {
            tieback_tongue(brush, pivot, side, 0.);
        });
    }
}

/// A scraper on the outer end of the middle tread, its blade running out from
/// the door, with trodden-off dirt behind its inner foot.
fn boot_scraper(kit: &mut Kit, front: Transform, side: f32) {
    use Finish::*;
    const FOOT_M: Vec3 = Vec3::new(0.024, 0.062, 0.018);
    let tread = STEP_TOP_M * (2. / 3.);
    let pose = front * Transform::from_xyz(side * SCRAPER_X_M, tread, 0.455);
    let foot = (SCRAPER_SPAN_M + FOOT_M.z) / 2.;
    for z in [-foot, foot] {
        kit.solid(
            ("boot scraper", Iron, IRON),
            pose,
            [0., FOOT_M.y / 2., z],
            FOOT_M.to_array(),
        );
    }
    for (rgb, y, size) in [
        (IRON, 0.044, [0.008, 0.024, SCRAPER_SPAN_M + 0.006]),
        // Boots rub the top edge bright.
        (BRIGHT_IRON, 0.0575, [0.006, 0.005, SCRAPER_SPAN_M + 0.006]),
    ] {
        kit.solid(("boot scraper", Iron, rgb), pose, [0., y, 0.], size);
    }
    // (z, y) of a low wedge banked against the house side of the inner foot.
    let heel = -foot - FOOT_M.z / 2.;
    let wedge = [
        Vec2::new(heel - 0.004, 0.),
        Vec2::new(heel + 0.006, 0.),
        Vec2::new(heel + 0.006, 0.012),
    ];
    let across = pose * Transform::from_rotation(Quat::from_rotation_y(-FRAC_PI_2));
    kit.shape("scraper residue", Stone, |brush| {
        extrude(brush, &wedge, &fan(3), [-0.016, 0.016], across, |_| RESIDUE);
    });
}

/// Iron rainwater pipes near the rear corners, from the cornice to the plinth.
fn downpipes(kit: &mut Kit, walls: Vec2, cornice: f32) {
    const NAME: &str = "downpipes";
    const FOOT_M: f32 = 0.08;
    const HEAD_M: f32 = 0.22;
    const CLIPS: usize = 3;
    let head = cornice - HEAD_M;
    for side in [-1., 1.] {
        let x = side * (walls.x / 2. + DOWNPIPE_PROUD_M);
        let z = DOWNPIPE_INSET_M - walls.y / 2.;
        kit.shape(NAME, Finish::Iron, |brush| {
            turned(
                brush,
                &[
                    (0., FOOT_M),
                    (DOWNPIPE_RADIUS_M, FOOT_M),
                    (DOWNPIPE_RADIUS_M, head + 0.02),
                    (0., head + 0.02),
                ],
                Vec3::new(x, 0., z),
                IRON,
                8,
            );
        });
        // The rain head tucks under the cornice.
        kit.block(
            NAME,
            Finish::Iron,
            IRON,
            Vec3::new(
                side * (walls.x / 2. + 0.07),
                (head + cornice + 0.02) / 2.,
                z,
            ),
            Vec3::new(0.15, HEAD_M + 0.02, 0.24),
        );
        for clip in 1..=CLIPS {
            let y = PLINTH_TOP_M + (head - PLINTH_TOP_M) * clip as f32 / (CLIPS + 1) as f32;
            kit.block(
                NAME,
                Finish::Iron,
                IRON,
                Vec3::new(side * (walls.x / 2. + 0.065), y, z),
                Vec3::new(0.15, 0.04, 0.15),
            );
        }
    }
}

/// One storey: a solid core inside a skin with the openings cut through it.
fn shell(
    kit: &mut Kit,
    walls: Vec2,
    y: [f32; 2],
    (finish, rgb): (Finish, u32),
    front: &[Opening],
    side: Opening,
) {
    let look = ("wall", finish, rgb);
    let (half, inner) = (walls.y / 2., walls.y / 2. - WINDOW_RECESS_M);
    kit.solid(
        look,
        Transform::IDENTITY,
        [0., (y[0] + y[1]) / 2., -WINDOW_RECESS_M / 2.],
        [
            walls.x - 2. * WINDOW_RECESS_M,
            y[1] - y[0],
            walls.y - WINDOW_RECESS_M,
        ],
    );
    // The front skin spans the corners, so the side skins stop behind it.
    let [left, right] = sides(walls.x);
    for (wall, run, openings) in [
        (
            Transform::from_xyz(0., 0., half),
            [-walls.x / 2., walls.x / 2.],
            front,
        ),
        (left, [-half, inner], &[side]),
        (right, [-inner, half], &[side]),
    ] {
        let mut fill = |x: [f32; 2], y: [f32; 2]| {
            kit.solid(
                look,
                wall,
                [
                    (x[0] + x[1]) / 2.,
                    (y[0] + y[1]) / 2.,
                    -WINDOW_RECESS_M / 2.,
                ],
                [x[1] - x[0], y[1] - y[0], WINDOW_RECESS_M],
            );
        };
        let mut from = run[0];
        for opening in openings {
            let jambs = [opening.x - opening.half, opening.x + opening.half];
            fill([from, jambs[0]], y);
            if opening.sill > y[0] {
                fill(jambs, [y[0], opening.sill]);
            }
            from = jambs[1];
        }
        fill([from, run[1]], y);
        for opening in openings {
            let arc = opening.arc(0.);
            kit.shape("wall", finish, |brush| {
                strip(
                    brush,
                    &arc.map(|p| p.with_y(y[1])),
                    &arc,
                    [-WINDOW_RECESS_M, 0.],
                    wall,
                    rgb,
                );
            });
        }
    }
}

/// A furnished window with its recessed stone jamb surround, stepped projecting
/// sill, arched drip-lintel and tapered keystone.
fn window(kit: &mut Kit, wall: Transform, opening: Opening, stone: u32, seed: u64) {
    room(kit, wall, opening, Some(seed), seed);
    surround(kit, wall, opening, stone);
    // Stepped Victorian stone sill: weathered wash top, proud drip nose,
    // recessed shadow throat and deep jamb seating into the window reveal.
    let s = opening.sill;
    let sill_half_w = opening.half + 0.16;
    let sill_section = [
        Vec2::new(-0.16, s - 0.105),
        Vec2::new(0.095, s - 0.105),
        Vec2::new(0.095, s - 0.072),
        Vec2::new(0.145, s - 0.072),
        Vec2::new(0.145, s - 0.022),
        Vec2::new(0.01, s + 0.004),
        Vec2::new(-0.16, s + 0.004),
    ];
    let sill_caps = [[0, 1, 2], [0, 2, 5], [0, 5, 6], [2, 3, 4], [2, 4, 5]];
    let sill_pose = wall
        * Transform::from_xyz(opening.x, 0., 0.).with_rotation(Quat::from_rotation_y(-FRAC_PI_2));
    kit.shape("window sills", Finish::Stone, |brush| {
        extrude(
            brush,
            &sill_section,
            &sill_caps,
            [-sill_half_w, sill_half_w],
            sill_pose,
            |_| stone,
        );
    });
    for side in [-1., 1.] {
        kit.solid(
            ("window sill corbels", Finish::Stone, stone),
            wall,
            [opening.x + side * (opening.half + 0.06), s - 0.145, 0.045],
            [0.08, 0.09, 0.105],
        );
    }
}

fn surround(kit: &mut Kit, wall: Transform, opening: Opening, stone: u32) {
    // Deep dressed stone jamb reveal extending back to the recessed sash plane.
    kit.shape("surrounds", Finish::Stone, |brush| {
        strip(
            brush,
            &opening.outline(0.1),
            &opening.outline(0.),
            [WINDOW_SASH_Z_M - 0.02, 0.085],
            wall,
            stone,
        );
    });
    // Projecting arched stone hood-mould / drip lintel over the arch head.
    kit.shape("window lintels", Finish::Stone, |brush| {
        strip(
            brush,
            &opening.arc(0.14),
            &opening.arc(0.095),
            [-0.01, 0.125],
            wall,
            stone,
        );
    });
    // Tapered Victorian keystone proud of both the surround and drip lintel.
    let keystone = [
        Vec2::new(opening.x - 0.055, opening.top - 0.015),
        Vec2::new(opening.x + 0.055, opening.top - 0.015),
        Vec2::new(opening.x + 0.085, opening.top + 0.165),
        Vec2::new(opening.x - 0.085, opening.top + 0.165),
    ];
    kit.shape("keystones", Finish::Stone, |brush| {
        extrude(brush, &keystone, &fan(4), [-0.04, 0.14], wall, |_| stone);
    });
}

// The lamp paper is opaque, so it hangs at the back of the room. Curtains,
// shelves and glazing bars stand in front of it as silhouettes.
fn room(kit: &mut Kit, wall: Transform, opening: Opening, shelf: Option<u64>, seed: u64) {
    use Finish::*;
    let Opening {
        x, half, sill, top, ..
    } = opening;
    let spring = opening.spring();
    let mut solid = |name, rgb, [dx, y, z]: [f32; 3], size| {
        kit.solid((name, Timber, rgb), wall, [x + dx, y, z], size);
    };
    solid(
        "room back",
        ROOM,
        [0., (sill + top) / 2., 0.01 - WINDOW_RECESS_M],
        [2. * half, top - sill, 0.02],
    );
    solid(
        "room floor",
        WOOD,
        [0., sill + 0.01, -WINDOW_RECESS_M / 2.],
        [2. * half, 0.02, WINDOW_RECESS_M - 0.04],
    );
    solid(
        "curtain rails",
        WOOD,
        [0., spring, -0.22],
        [2. * half, 0.05, 0.05],
    );
    for (dx, y, size) in [
        (0., (sill + top) / 2., [0.048, top - sill, 0.048]),
        (0., spring, [2. * half, 0.048, 0.048]),
    ] {
        solid("glazing bars", WOOD, [dx, y, WINDOW_SASH_Z_M], size);
    }
    if half > 0.5 {
        for dx in [-half / 2., half / 2.] {
            solid(
                "glazing bars",
                WOOD,
                [dx, (sill + spring) / 2., WINDOW_SASH_Z_M],
                [0.04, spring - sill, 0.04],
            );
        }
    }
    if let Some(items) = shelf {
        let board = sill + 0.4 * (spring - sill);
        solid(
            "shelves",
            WOOD,
            [0., board, -0.30],
            [2. * half - 0.02, 0.03, 0.09],
        );
        for (i, rgb) in [SHUTTER, BRICK, LEAF].into_iter().enumerate() {
            let height = choose([0.09, 0.14, 0.19], items, 8 * i as u32 + 11);
            solid(
                "shelves",
                rgb,
                [
                    (i as f32 - 1.) * half * 0.42,
                    board + 0.01 + height / 2.,
                    -0.30,
                ],
                [0.09, height, 0.07],
            );
        }
    }
    // Recessed perimeter timber sash frame inside the stone jamb reveal.
    kit.shape("glazing bars", Timber, |brush| {
        strip(
            brush,
            &opening.outline(0.),
            &opening.outline(-0.045),
            [WINDOW_SASH_Z_M - 0.025, WINDOW_SASH_Z_M + 0.025],
            wall,
            WOOD,
        );
    });
    let cloth = choose(CURTAINS, seed, 32);
    for side in [-1., 1.] {
        let mut drape = [(0.68, sill), (1., sill), (1., spring), (0.45, spring)]
            .map(|(reach, y)| Vec2::new(x + side * half * reach, y));
        if side < 0. {
            drape.reverse();
        }
        kit.shape("curtains", Timber, |brush| {
            extrude(brush, &drape, &fan(4), [-0.24, -0.20], wall, |_| cloth);
        });
    }
    let mut pane = glass(opening).outline(PANE_GROW_M);
    pane.reverse();
    kit.shape("window panes", Glass, |brush| {
        extrude(
            brush,
            &pane,
            &fan(pane.len()),
            [0.02 - WINDOW_RECESS_M, 0.04 - WINDOW_RECESS_M],
            wall,
            // The material holds the paper colour.
            |_| 0xffffff,
        );
    });
}

fn shutters(kit: &mut Kit, wall: Transform, opening: Opening) {
    let [height, middle] = [opening.top - opening.sill, opening.sill + opening.top];
    let middle = middle / 2.;
    for side in [-SHUTTER_OFFSET_M, SHUTTER_OFFSET_M] {
        let x = opening.x + side;
        kit.solid(
            ("shutters", Finish::Timber, SHUTTER),
            wall,
            [x, middle, 0.06],
            [0.25, height, 0.08],
        );
        // Two raised fields per leaf, seated 2 mm into it. Near mesh only.
        for half in [-1., 1.] {
            kit.solid(
                ("shutter panels", Finish::Timber, SHUTTER_PANEL),
                wall,
                [x, middle + half * height / 4., 0.107],
                [0.16, height / 2. - 0.11, 0.018],
            );
        }
    }
}

fn flowers(kit: &mut Kit, wall: Transform, x: f32) {
    use Finish::Timber;
    kit.solid(
        ("flower box leaves", Timber, LEAF),
        wall,
        [x, 0.94, 0.18],
        [1.11, 0.14, 0.33],
    );
    kit.solid(
        ("flower box", Timber, WOOD),
        wall,
        [x, 0.82, 0.17],
        [1.24, 0.16, 0.4],
    );
    let at = wall.transform_point(Vec3::new(x, 0.78, 0.24));
    kit.add("flower box blooms", Timber, flower_box().translated_by(at));
}

/// A canted bay on stepped corbels that rises into the gable overhang.
/// `bay` is centred on the wall face and `opening` is its front light.
fn oriel(kit: &mut Kit, bay: Transform, opening: Opening, h: f32, stone: u32, seed: u64) {
    use Finish::*;
    const BODY_M: f32 = ORIEL_BODY_M[2];
    let plan = |back: f32, front: f32, depth: f32| {
        [(-back, 0.), (-front, depth), (front, depth), (back, 0.)].map(Vec2::from)
    };
    let slab = plan(0.62, 0.38, ORIEL_M);
    let body = plan(ORIEL_BODY_M[0], ORIEL_BODY_M[1], BODY_M);
    let head = opening.top + 0.06;
    let mut tier = |finish, rgb, plan: &[Vec2], y| {
        kit.shape("oriel", finish, |brush| prism(brush, plan, y, bay, rgb));
    };
    tier(Stone, stone, &slab.map(|p| p * 0.4), [2.46, 2.58]);
    tier(Stone, stone, &slab.map(|p| p * 0.7), [2.58, ORIEL_FOOT_M]);
    tier(Stone, stone, &slab, [ORIEL_FOOT_M, 2.8]);
    // The sill course doubles as the room floor.
    if opening.sill - 0.06 > 2.8 + 0.01 {
        tier(Timber, WOOD, &body, [2.8, opening.sill - 0.06]);
    }
    tier(Stone, stone, &slab, [opening.sill - 0.06, opening.sill]);
    tier(Stone, stone, &slab, [head, head + 0.07]);
    tier(Timber, WOOD, &body, [head + 0.07, h - ORIEL_HEAD_GAP_M]);

    let light = [opening.sill, head];
    let arc = opening.arc(0.);
    kit.shape("oriel", Timber, |brush| {
        strip(
            brush,
            &arc.map(|p| p.with_y(head)),
            &arc,
            [BODY_M - 0.06, BODY_M],
            bay,
            WOOD,
        );
    });
    for side in [-1., 1.] {
        kit.solid(
            ("oriel", Timber, WOOD),
            bay,
            [
                side * (opening.half + ORIEL_BODY_M[1]) / 2.,
                (light[0] + light[1]) / 2.,
                BODY_M - 0.03,
            ],
            [ORIEL_BODY_M[1] - opening.half, light[1] - light[0], 0.06],
        );
        // Canted lights run from the wall to the front post. `along` is a
        // fraction of that run and `depth` is metres in from its face.
        let [from, to] = ORIEL_CANT_M.map(Vec2::from);
        let inward = -(to - from).normalize().perp();
        let mut cant = |name, finish, rgb, along: [f32; 2], depth: [f32; 2], y| {
            let corner = |t: f32, m: f32| {
                let p = from.lerp(to, t) + inward * m;
                Vec2::new(-side * p.x, p.y)
            };
            let mut plan = [
                corner(along[0], depth[0]),
                corner(along[1], depth[0]),
                corner(along[1], depth[1]),
                corner(along[0], depth[1]),
            ];
            if side > 0. {
                plan.reverse();
            }
            kit.shape(name, finish, |brush| prism(brush, &plan, y, bay, rgb));
        };
        cant("oriel", Timber, WOOD, [0., 0.12], [-0.015, 0.04], light);
        cant("oriel", Timber, WOOD, [0.88, 1.], [-0.015, 0.04], light);
        let spring = opening.spring();
        cant(
            "glazing bars",
            Timber,
            WOOD,
            [0.06, 0.94],
            [-0.01, 0.03],
            [spring - 0.025, spring + 0.025],
        );
        cant(
            "window panes",
            Glass,
            0xffffff,
            ORIEL_CANT_GLASS,
            [0.005, 0.02],
            light,
        );
    }
    // Oblique views pass the room's back board, so light the whole bay.
    kit.solid(
        ("window panes", Glass, 0xffffff),
        bay,
        [0., (light[0] + light[1]) / 2., 0.02],
        [1.1, light[1] - light[0], 0.02],
    );
    let glazed = bay * Transform::from_xyz(0., 0., BODY_M);
    room(kit, glazed, opening, Some(seed >> 2), seed >> 9);
}

fn balcony(kit: &mut Kit, wall: Transform, door: Opening, stone: u32, seed: u64) {
    const HALF_M: f32 = BALCONY_HALF_M;
    const POST_M: f32 = RAIL_POST_M;
    room(kit, wall, door, None, seed);
    surround(kit, wall, door, stone);
    kit.solid(
        ("balcony deck", Finish::Stone, stone),
        wall,
        [
            0.,
            DECK_TOP_M - DECK_THICKNESS_M / 2.,
            BALCONY_M / 2. - 0.01,
        ],
        [
            2. * (HALF_M + DECK_LIP_M),
            DECK_THICKNESS_M,
            BALCONY_M + 0.02,
        ],
    );
    let mut iron = |at: [f32; 3], size| {
        let at = [at[0], DECK_TOP_M + at[1], at[2]];
        kit.solid(("balcony rail", Finish::Iron, IRON), wall, at, size);
    };
    let outer = BALCONY_M - POST_M / 2.;
    let flank = HALF_M - POST_M / 2.;
    for y in [0.07, RAIL_M - 0.15, RAIL_M - 0.02] {
        iron([0., y, outer], [2. * HALF_M, 0.04, POST_M]);
        for side in [-flank, flank] {
            iron([side, y, BALCONY_M / 2.], [POST_M, 0.04, BALCONY_M]);
        }
    }
    let mut upright = |x, z, width| {
        iron([x, RAIL_M / 2., z], [width, RAIL_M, width]);
    };
    for side in [-flank, flank] {
        upright(side, outer, POST_M);
        for i in 1..=4 {
            upright(side, outer - i as f32 * BALUSTER_PITCH_M, 0.016);
        }
    }
    for i in -5..=5 {
        upright(i as f32 * BALUSTER_PITCH_M, outer, 0.016);
    }
}

fn corners() -> [(f32, f32); 4] {
    [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)]
}

// Alternating long and short blocks with open joints over the corner posts.
fn quoins(walls: Vec2, reach: f32, [lo, hi]: [f32; 2], seed: u64) -> Mesh {
    const COURSE_M: f32 = 0.32;
    const JOINT_M: f32 = 0.02;
    const PROUD_M: f32 = 0.125;
    let courses = ((hi - lo) / COURSE_M).round().max(1.) as usize;
    let pitch = (hi - lo) / courses as f32;
    let mut brush = Brush::default();
    for (corner, (x, z)) in corners().into_iter().enumerate() {
        for course in 0..courses {
            let long = (course as u64 + seed).is_multiple_of(2);
            let inset = if long {
                Vec2::new(reach, 0.2)
            } else {
                Vec2::new(0.16, 0.42)
            };
            let size = inset + Vec2::splat(PROUD_M);
            let centre = walls / 2. + Vec2::splat(PROUD_M) - size / 2.;
            let tone = choose(STONES, seed, ((corner * 11 + course * 5) % 61) as u32);
            cuboid(
                &mut brush,
                Transform::from_xyz(
                    x * centre.x,
                    lo + pitch * (course as f32 + 0.5),
                    z * centre.y,
                ),
                Vec3::new(size.x, pitch - JOINT_M, size.y),
                tone,
            );
        }
    }
    brush.finish()
}

// A low, swept eave and a folded ridge. The same profile scales to each lot.
fn roof(kit: &mut Kit, walls: Vec2, [h, peak]: [f32; 2], attic: bool, profile: Profile) {
    use Finish::*;
    let height = peak - h;
    let span = walls + Vec2::splat(2. * EAVE_M);
    let half = walls.y / 2.;
    // Unit profile: x spans the eaves and y runs from the eave to the ridge.
    let at = |x: f32, y: f32| Vec2::new(x * span.x, h + y * height);
    let fascia_x = 0.5 - ROOF_EAVE_SLATE_OVERHANG_M / span.x;
    let fascia_y = 0.24 * (0.5 - fascia_x) / (0.5 - 0.31);
    let fascia_upper = [
        (fascia_x, fascia_y),
        (0.31, 0.24),
        (0., 1.),
        (-0.31, 0.24),
        (-fascia_x, fascia_y),
    ];
    let outline: Vec<Vec2> = fascia_upper
        .iter()
        .rev()
        .map(|&(x, y)| at(x, y - ROOF_SLAB_RATIO))
        .chain(fascia_upper.iter().map(|&(x, y)| at(x, y)))
        .collect();
    let caps: Vec<[usize; 3]> = (0..4)
        .flat_map(|k| [[k, k + 1, 8 - k], [k, 8 - k, 9 - k]])
        .collect();
    let fascia_z = half + EAVE_M - ROOF_EAVE_SLATE_OVERHANG_M;
    let mut shell = Brush::default();
    extrude(
        &mut shell,
        &outline,
        &caps,
        [-fascia_z, fascia_z],
        Transform::IDENTITY,
        |normal| if normal.y > 0.15 { SLATE } else { FASCIA },
    );
    kit.add("roof", Slate, shell.finish());
    slates(
        kit,
        [
            ROOF_PROFILE_UPPER[0],
            ROOF_PROFILE_UPPER[1],
            ROOF_PROFILE_UPPER[2],
        ]
        .map(|(x, y)| at(x, y)),
        half,
    );
    // Crisp overhanging slate-tile verge coping along both front and back gable ends.
    let verge_half_t = ROOF_EAVE_SLATE_THICKNESS_M / 2.;
    let verge_outer = half + EAVE_M - 0.002;
    let verge_inner = fascia_z - 0.03;
    let mut verge_profile = ROOF_PROFILE_UPPER.map(|(x, y)| {
        let p = at(x, y);
        Vec2::new(p.x.clamp(-(span.x / 2. - 0.002), span.x / 2. - 0.002), p.y)
    });
    // `ROOF_PROFILE_UPPER` runs right-to-left; `strip` expects left-to-right polylines.
    verge_profile.reverse();
    let verge_top = verge_profile.map(|p| p + Vec2::Y * verge_half_t);
    let verge_bot = verge_profile.map(|p| p - Vec2::Y * verge_half_t);
    for z_range in [[-verge_outer, -verge_inner], [verge_inner, verge_outer]] {
        kit.shape("slate courses", Slate, |brush| {
            strip(
                brush,
                &verge_top,
                &verge_bot,
                z_range,
                Transform::IDENTITY,
                SLATES[2],
            );
        });
    }

    // The gable wall tucks into the slab and its underside closes the soffit.
    let inset = fascia_x - 0.04 / span.x;
    let mid = ROOF_SLAB_RATIO / 2.;
    let outline = [
        (0., -ROOF_SLAB_RATIO),
        (inset, -ROOF_SLAB_RATIO),
        (inset, -mid),
        (0.31, 0.24 - mid),
        (0., 1. - mid),
        (-0.31, 0.24 - mid),
        (-inset, -mid),
        (-inset, -ROOF_SLAB_RATIO),
    ]
    .map(|(x, y)| at(x, y));
    let mut gable = Brush::default();
    extrude(
        &mut gable,
        &outline,
        &fan(outline.len()),
        [-half - 0.5, half + 0.5],
        Transform::IDENTITY,
        |normal| if normal.y < -0.5 { FASCIA } else { GABLE },
    );
    kit.add("gable", Plaster, gable.finish());

    kit.block(
        "ridge",
        Timber,
        WOOD,
        Vec3::Y * peak,
        Vec3::new(0.28, 0.2, 2. * half + 1.24),
    );
    kit.block(
        "ridge trim",
        Iron,
        TRIM,
        Vec3::Y * (peak + 0.09),
        Vec3::new(0.14, 0.046, 2. * half + 1.25),
    );
    // Iron spears along the ridge, clear of the finials and raised gables.
    let spears = ((walls.y / 2.) / CRESTING_PITCH_M) as i32;
    kit.shape("ridge cresting", Iron, |brush| {
        for i in -spears..=spears {
            turned(
                brush,
                &[(0., 0.), (0.018, 0.), (0.045, 0.12), (0., 0.28)],
                Vec3::new(0., peak + 0.1, i as f32 * CRESTING_PITCH_M),
                IRON,
                4,
            );
        }
    });
    let [lift, past] = profile.finial_foot();
    for sign in [-1., 1.] {
        let foot = Vec3::new(0., peak + lift, sign * (half + past));
        kit.shape("finials", Timber, |brush| {
            lathe(
                brush,
                &[
                    (0., 0.),
                    (0.075, 0.),
                    (0.05, 0.08),
                    (0.025, 0.13),
                    (0.075, 0.23),
                    (0.025, 0.33),
                    (0.035, 0.37),
                    (0., 0.62),
                ],
                foot,
                IRON,
            );
        });
    }
    if attic {
        gablet(kit, Transform::from_xyz(0., h, half + 0.5), height);
    }
    let under_ridge = peak - ROOF_SLAB_RATIO * height;
    for sign in [-1., 1.] {
        // The gablet takes the front post's place.
        if attic && sign > 0. {
            continue;
        }
        kit.block(
            "king post",
            Timber,
            WOOD,
            Vec3::new(0., (h + under_ridge) / 2., sign * (half + 0.53)),
            Vec3::new(0.14, under_ridge - h, 0.1),
        );
    }
}

// Lapped courses with a crisp overhanging eave starter course.
fn slates(kit: &mut Kit, slope: [Vec2; 3], half: f32) {
    const PITCH_M: f32 = 0.3;
    let reach = half + EAVE_M - 0.004;
    // Overhanging eave starter course reaching out to EAVE_M with crisp vertical drip thickness.
    let eave_along = (slope[1] - slope[0]).normalize();
    let eave_tip = slope[0] - Vec2::X * 0.002;
    let eave_inner = eave_tip + eave_along * 0.14;
    let eave_lip = [
        eave_tip - Vec2::Y * (ROOF_EAVE_SLATE_THICKNESS_M * 0.55),
        eave_tip + Vec2::Y * (ROOF_EAVE_SLATE_THICKNESS_M * 0.45),
        eave_inner + Vec2::Y * 0.015,
        eave_inner - Vec2::Y * 0.02,
    ];
    let eave_mirrored = [3, 2, 1, 0].map(|i| eave_lip[i] * Vec2::new(-1., 1.));
    kit.shape("slate courses", Finish::Slate, |brush| {
        for outline in [eave_lip, eave_mirrored] {
            extrude(
                brush,
                &outline,
                &fan(4),
                [-reach, reach],
                Transform::IDENTITY,
                |_| SLATES[0],
            );
        }
    });
    let mut brush = Brush::default();
    for (run_idx, run) in slope.windows(2).enumerate() {
        let along = (run[1] - run[0]).normalize();
        let up = -along.perp();
        let length = run[0].distance(run[1]);
        let courses = (length / PITCH_M).round().max(1.) as usize;
        let pitch = length / courses as f32;
        for course in 0..courses {
            let foot = pitch * course as f32;
            // Keep the first lapped course clear of the eave tip while overlapping the starter lip.
            let foot = foot
                + if run_idx == 0 && course == 0 {
                    0.06
                } else {
                    0.
                };
            let at = |along_m: f32, up_m: f32| run[0] + along * along_m + up * up_m;
            let wedge = [
                at(foot, -0.02),
                at(foot, 0.036),
                at(pitch * (course + 1) as f32, -0.004),
            ];
            let tint = SLATES[course % SLATES.len()];
            let mirrored = [2, 1, 0].map(|i: usize| wedge[i] * Vec2::new(-1., 1.));
            for outline in [wedge, mirrored] {
                extrude(
                    &mut brush,
                    &outline,
                    &fan(3),
                    [-reach, reach],
                    Transform::IDENTITY,
                    |_| tint,
                );
            }
        }
    }
    kit.add("slate courses", Finish::Slate, brush.finish());
}

/// A small gabled attic light on the street pediment. `face` is the
/// pediment's front plane at the eave, and `height` is eave to ridge.
fn gablet(kit: &mut Kit, face: Transform, height: f32) {
    use Finish::*;
    let point = |(x, y): (f32, f32)| Vec2::new(x, y * height);
    let body = [
        (-0.4, 0.04),
        (0.4, 0.04),
        (0.4, 0.42),
        (0., 0.81),
        (-0.4, 0.42),
    ]
    .map(point);
    kit.shape("gablet", Plaster, |brush| {
        extrude(brush, &body, &fan(5), [-0.05, 0.05], face, |_| GABLE);
    });
    kit.shape("gablet", Slate, |brush| {
        strip(
            brush,
            &[(-0.5, 0.37), (0., 0.85), (0.5, 0.37)].map(point),
            &[(-0.5, 0.31), (0., 0.79), (0.5, 0.31)].map(point),
            [-0.05, 0.115],
            face,
            TILE,
        );
    });
    let light = Opening {
        x: 0.,
        half: 0.17,
        sill: 0.14 * height,
        top: 0.58 * height,
        arch_rise: None,
    };
    kit.shape("gablet", Timber, |brush| {
        strip(
            brush,
            &light.outline(0.05),
            &light.outline(0.),
            [0.04, 0.09],
            face,
            WOOD,
        );
    });
    // The sill sheds forward, and a near-only bead under its nose throws the
    // drip clear of the pediment. Both are (outward, up) sections swept along x.
    let s = light.sill;
    let across = face * Transform::from_rotation(Quat::from_rotation_y(-FRAC_PI_2));
    for (name, half, section) in [
        (
            "gablet",
            0.25,
            [(0.03, -0.045), (0.11, -0.045), (0.11, -0.008), (0.03, 0.02)],
        ),
        (
            "gablet drip",
            0.245,
            [
                (0.092, -0.058),
                (0.107, -0.063),
                (0.107, -0.042),
                (0.092, -0.042),
            ],
        ),
    ] {
        let section = section.map(|(z, y)| Vec2::new(z, s + y));
        kit.shape(name, Timber, |brush| {
            extrude(brush, &section, &fan(4), [-half, half], across, |_| WOOD);
        });
    }
    let mut pane = light.outline(0.);
    pane.reverse();
    kit.shape("window panes", Glass, |brush| {
        extrude(brush, &pane, &fan(pane.len()), [0.04, 0.06], face, |_| {
            0xffffff
        });
    });
    kit.solid(
        ("glazing bars", Timber, WOOD),
        face,
        [0., (light.sill + light.top) / 2., 0.065],
        [0.03, light.top - light.sill, 0.03],
    );
    kit.solid(
        ("glazing bars", Timber, WOOD),
        face,
        [0., light.spring(), 0.065],
        [0.34, 0.03, 0.03],
    );
}

// Bolt a replaceable strip to the bottom rail. Boot scuffs cluster on the
// knob side beside a contrasting, riveted repair.
fn kickplate(kit: &mut Kit, front: Transform, sill: f32, leaf_face: f32) {
    let rail = front * Transform::from_xyz(0., sill + 0.075, leaf_face);
    kit.solid(
        ("kickplate", Finish::Iron, IRON),
        rail,
        [0., 0., 0.003],
        [0.88, 0.1, 0.008],
    );
    kit.solid(
        ("plate splice", Finish::Iron, TRIM),
        rail,
        [0.305, 0., 0.009],
        [0.13, 0.084, 0.006],
    );

    // Each small detail is a closed wedge with its rear point buried in
    // the mounting surface. Two boxes and six wedges use the 48 spare triangles.
    let mut fit = |name, rgb, at: [f32; 3], size: [f32; 3]| {
        let centre = Vec3::from_array(at);
        let Vec3 { x, y, z } = Vec3::from_array(size) * 0.5;
        let a = centre + Vec3::new(-x, -y, z);
        let b = centre + Vec3::new(x, 0., z);
        let c = centre + Vec3::new(-x, y, z);
        let back = centre - Vec3::Z * z;
        kit.shape(name, Finish::Iron, |brush| {
            for face in [[a, b, c], [b, a, back], [c, b, back], [a, c, back]] {
                brush.triangle(face.map(|point| rail * point), rgb);
            }
        });
    };
    for x in [-0.407, 0.407] {
        fit(
            "plate bolt",
            BRIGHT_IRON,
            [x, 0., 0.009],
            [0.019, 0.019, 0.006],
        );
    }
    for (x, y, width) in [(0.129, -0.016, 0.114), (0.151, 0.002, 0.073)] {
        fit(
            "plate scuff",
            BRIGHT_IRON,
            [x, y, 0.007],
            [width, 0.007, 0.002],
        );
    }
    for x in [0.262, 0.348] {
        fit("splice rivet", IRON, [x, 0., 0.014], [0.016, 0.016, 0.006]);
    }
}

fn door(
    kit: &mut Kit,
    front: Transform,
    portal: Opening,
    forge: bool,
    stone: u32,
    seed: u64,
) -> Option<Part> {
    use Finish::*;
    let spring = portal.spring();
    let rise = portal.rise();
    // Deep dressed-stone portal jambs and arch surround lining the recessed entry.
    kit.shape("door surround", Stone, |brush| {
        strip(
            brush,
            &portal.outline(0.1),
            &portal.outline(0.),
            [-DOOR_RECESS_M, 0.075],
            front,
            stone,
        );
    });
    // Projecting stone threshold sill sitting cleanly proud of STEP_TOP_M and PLINTH_TOP_M
    // so its top face has zero coplanar overlap with the portal wall fill, plinth or top step.
    const THRESHOLD_H: f32 = 0.07;
    let threshold_top = STEP_TOP_M + DOOR_THRESHOLD_PROUD_M;
    kit.solid(
        ("door threshold", Stone, stone),
        front,
        [0., threshold_top - THRESHOLD_H / 2., -0.05],
        [2. * portal.half + 0.28, THRESHOLD_H, DOOR_RECESS_M + 0.14],
    );
    // Moulded stone impost caps where the door jambs meet the arch spring line.
    for side in [-1., 1.] {
        kit.solid(
            ("door imposts", Stone, stone),
            front,
            [side * (portal.half + 0.065), spring, 0.045],
            [0.16, 0.075, 0.13],
        );
    }
    // Subtle radial arch voussoirs with a proud central keystone tucked under the porch hood.
    const VOUSSOIRS: usize = 7;
    let center = VOUSSOIRS / 2;
    for k in 0..VOUSSOIRS {
        let t0 = (k as f32 + 0.08) / VOUSSOIRS as f32 * PI;
        let t1 = (k as f32 + 0.92) / VOUSSOIRS as f32 * PI;
        let is_key = k == center;
        let outer = if is_key { 0.096 } else { 0.09 };
        let pt = |grow: f32, t: f32| {
            let (sin, cos) = t.sin_cos();
            Vec2::new(
                portal.x - (portal.half + grow) * cos,
                spring + (rise + grow) * sin,
            )
        };
        let wedge = [pt(0.004, t0), pt(0.004, t1), pt(outer, t1), pt(outer, t0)];
        let name = if is_key {
            "door keystone"
        } else {
            "door voussoirs"
        };
        let z_front = if is_key { 0.135 } else { 0.105 };
        let tint = if is_key {
            stone
        } else {
            choose(STONES, seed, ((k * 7 + 3) % 53) as u32)
        };
        kit.shape(name, Stone, |brush| {
            extrude(brush, &wedge, &fan(4), [-0.02, z_front], front, |_| tint);
        });
    }

    // Recessed timber door casing inside the stone jamb reveal.
    kit.shape("door", Timber, |brush| {
        strip(
            brush,
            &portal.outline(0.),
            &portal.outline(-0.065),
            [-DOOR_RECESS_M, -DOOR_RECESS_M + 0.09],
            front,
            WOOD,
        );
    });
    // Recessed transom rail dividing the door leaf from the arched fanlight.
    let leaf_top = spring - 0.02;
    let leaf_h = leaf_top - portal.sill;
    let leaf_mid_y = (portal.sill + leaf_top) / 2.;
    let leaf_z = -DOOR_RECESS_M + 0.05;
    kit.solid(
        ("door", Timber, WOOD),
        front,
        [0., spring - 0.01, leaf_z + 0.015],
        [2. * portal.half - 0.02, 0.055, 0.065],
    );
    // Main recessed timber door leaf behind the wall plane.
    kit.solid(
        ("door", Timber, BRICK),
        front,
        [0., leaf_mid_y, leaf_z],
        [2. * portal.half - 0.08, leaf_h, 0.048],
    );
    if forge {
        kickplate(kit, front, portal.sill, leaf_z + 0.024);
    }
    // Raised Victorian door panels for crisp gray-clay relief inside the recess.
    for side in [-0.22, 0.22] {
        for (py, ph) in [(portal.sill + 0.42, 0.56), (portal.sill + 1.12, 0.54)] {
            kit.solid(
                ("door panels", Timber, WOOD),
                front,
                [side, py, leaf_z + 0.028],
                [0.31, ph, 0.022],
            );
        }
    }
    // Recessed arched fanlight glazing behind the transom bar.
    let fanlight_arch = portal.arc(FANLIGHT_GROW_M);
    let mut fanlight: Vec<Vec2> = fanlight_arch.into_iter().collect();
    fanlight.reverse();
    kit.shape("door fanlight", Glass, |brush| {
        extrude(
            brush,
            &fanlight,
            &fan(fanlight.len()),
            [-DOOR_RECESS_M - 0.02, -DOOR_RECESS_M],
            front,
            |_| 0xffffff,
        );
    });
    kit.solid(
        ("door", Timber, WOOD),
        front,
        [0., spring + rise * 0.45, leaf_z + 0.01],
        [0.035, rise * 0.9, 0.032],
    );
    // Hardware mounted directly on the recessed door leaf face.
    kit.solid(
        ("knob", Iron, AMBER),
        front,
        [0.33, 1.02, leaf_z + 0.048],
        [0.075, 0.075, 0.055],
    );
    for side in [-0.35, 0.35] {
        for y in [0.62, 1.56] {
            kit.solid(
                ("hinges", Iron, IRON),
                front,
                [side, y, leaf_z + 0.036],
                [0.21, 0.064, 0.032],
            );
        }
    }
    kit.solid(
        ("porch trim", Iron, TRIM),
        front,
        [0., PORCH_HOOD_BASE_Y_M + 0.025, PORCH_HOOD_DEPTH_M + 0.015],
        [2. * PORCH_HOOD_HALF_WIDTH_M + 0.02, 0.055, 0.05],
    );
    // Hanging lantern: rod, cap, light and base.
    let [lamp_x, lamp_y, lamp_z] = PORCH_LAMP_M;
    for (finish, rgb, y, size) in [
        (Iron, IRON, 2.02, [0.045, 0.4, 0.045]),
        (Iron, IRON, 1.91, [0.28, 0.07, 0.28]),
        (Glass, 0xffffff, lamp_y, PORCH_LAMP_SIZE_M),
        (Iron, IRON, 1.55, [0.26, 0.07, 0.26]),
    ] {
        kit.solid(
            ("porch lamp", finish, rgb),
            front,
            [lamp_x, y, lamp_z],
            size,
        );
    }
    // Lots are graded to the base height, so the treads divide a fixed rise.
    let scraper_side = choose([1., -1., 1.], seed, 48);
    let mut plain_tread = None;
    for tread in 0..3 {
        let top = STEP_TOP_M * (1. - tread as f32 / 3.);
        let at = [0., top - 0.54, 0.16 + 0.29 * tread as f32];
        let size = [1.55, 1.08, 0.3];
        if forge && tread == 2 {
            let mut plain = Kit::default();
            plain.solid(("steps", Stone, stone), front, at, size);
            plain_tread = plain.0.pop();
            vault_light(kit, front, (at.into(), size.into()), -scraper_side, stone);
        } else {
            kit.solid(("steps", Stone, stone), front, at, size);
        }
    }

    boot_scraper(kit, front, scraper_side);

    // Pitched porch hood swept across the door, supported by paired timber corbel brackets.
    let section = [
        (0., PORCH_HOOD_BASE_Y_M),
        (PORCH_HOOD_DEPTH_M, PORCH_HOOD_BASE_Y_M),
        (PORCH_HOOD_DEPTH_M, PORCH_HOOD_EAVE_Y_M),
        (0., PORCH_HOOD_PEAK_Y_M),
    ]
    .map(Vec2::from);
    let hood_pose = front * Transform::from_rotation(Quat::from_rotation_y(-FRAC_PI_2));
    kit.shape("porch hood", Slate, |brush| {
        extrude(
            brush,
            &section,
            &fan(section.len()),
            [-PORCH_HOOD_HALF_WIDTH_M, PORCH_HOOD_HALF_WIDTH_M],
            hood_pose,
            |_| if forge { SLATE } else { TILE },
        );
    });
    let corbel = [
        Vec2::new(0., PORCH_HOOD_BASE_Y_M - 0.30),
        Vec2::new(0.09, PORCH_HOOD_BASE_Y_M - 0.30),
        Vec2::new(0.46, PORCH_HOOD_BASE_Y_M - 0.06),
        Vec2::new(0.46, PORCH_HOOD_BASE_Y_M),
        Vec2::new(0., PORCH_HOOD_BASE_Y_M),
    ];
    for side in [-1., 1.] {
        let corbel_pose = front
            * Transform::from_xyz(side * (PORCH_HOOD_HALF_WIDTH_M - 0.10), 0., 0.)
                .with_rotation(Quat::from_rotation_y(-FRAC_PI_2));
        kit.shape("porch hood", Timber, |brush| {
            extrude(
                brush,
                &corbel,
                &fan(corbel.len()),
                [-0.04, 0.04],
                corbel_pose,
                |_| WOOD,
            );
        });
    }
    plain_tread
}

/// Corners of a level rectangle, counter-clockwise seen from above.
fn plan_rect(centre: Vec2, half: Vec2) -> [Vec2; 4] {
    [[1., -1.], [-1., -1.], [-1., 1.], [1., 1.]].map(|turn| centre + half * Vec2::from(turn))
}

/// Lens centres about the middle of the insert, x across the tread's end and y
/// towards the street.
fn lens_centres() -> [Vec2; 8] {
    std::array::from_fn(|i| LENS_PITCH_M * Vec2::new((i % 2) as f32 - 0.5, (i / 2) as f32 - 1.5))
}

/// Forge vault lights: the lowest tread with a pocket cut in one end, an iron
/// frame flush with its top and eight shallow glass lenses sunk in the frame.
/// `tread` is the centre and size of the uncut stone.
fn vault_light(kit: &mut Kit, front: Transform, (at, size): (Vec3, Vec3), side: f32, stone: u32) {
    let top = at.y + size.y / 2.;
    let floor = top - VAULT_DEPTH_M;
    let centre = Vec2::new(side * VAULT_X_M, VAULT_Z_M);
    let half = LENS_PITCH_M * Vec2::new(1., 2.);
    let point = |p: Vec2, y: f32| front.transform_point(Vec3::new(p.x, y, p.y));
    let quad = |brush: &mut Brush, [a, b, c, d]: [Vec3; 4], rgb: u32| {
        brush.triangle([a, b, c], rgb);
        brush.triangle([a, c, d], rgb);
    };
    kit.shape("steps", Finish::Stone, |brush| {
        let outer = plan_rect(at.xz(), size.xz() / 2.);
        let inner = plan_rect(centre, half + VAULT_JOINT_M);
        let low = at.y - size.y / 2.;
        for i in 0..4 {
            let j = (i + 1) % 4;
            let [a, b, c, d] = [outer[i], outer[j], inner[i], inner[j]];
            quad(
                brush,
                [point(a, top), point(b, top), point(d, top), point(c, top)],
                stone,
            );
            quad(
                brush,
                [point(a, low), point(b, low), point(b, top), point(a, top)],
                stone,
            );
            quad(
                brush,
                [
                    point(d, floor),
                    point(c, floor),
                    point(c, top),
                    point(d, top),
                ],
                stone,
            );
        }
        quad(brush, [3, 2, 1, 0].map(|i| point(outer[i], low)), stone);
        quad(brush, inner.map(|p| point(p, floor)), stone);
    });
    // The frame seats 2 mm into the pocket floor. Each cell is a square with an
    // eight-sided hole, and only the outline's edges get an outer wall.
    let foot = floor - 0.002;
    let turn = |k: usize| {
        let (sin, cos) = (TAU * (k % 8) as f32 / 8.).sin_cos();
        Vec2::new(cos, -sin)
    };
    kit.shape("vault light frame", Finish::Iron, |brush| {
        for lens in lens_centres() {
            let cell = centre + lens;
            let hole = |k| cell + turn(k) * LENS_RADIUS_M;
            // The square's corners sit on the odd eighths.
            let corner = |k| cell + turn(k).signum() * (LENS_PITCH_M / 2.);
            let mut face = |points: [Vec2; 3]| {
                brush.triangle(points.map(|p| point(p, top)), IRON);
                let [a, b, c] = points.map(|p| point(p, foot));
                brush.triangle([c, b, a], IRON);
            };
            for k in 0..8 {
                face([hole(k), corner(k | 1), hole(k + 1)]);
            }
            for k in [1, 3, 5, 7] {
                face([corner(k), corner(k + 2), hole(k + 1)]);
            }
            for k in 0..8 {
                let [a, b] = [hole(k + 1), hole(k)];
                let wall = [point(a, foot), point(b, foot), point(b, top), point(a, top)];
                quad(brush, wall, IRON);
            }
            for k in [1, 3, 5, 7] {
                let [a, b] = [corner(k), corner(k + 2)];
                if ((a + b) / 2. - centre)
                    .abs()
                    .cmpge(half - TOLERANCE_JOIN_M)
                    .any()
                {
                    let wall = [point(a, foot), point(b, foot), point(b, top), point(a, top)];
                    quad(brush, wall, IRON);
                }
            }
        }
    });
    // Shallow domes 5 mm below the frame's face, rims just inside its metal.
    kit.shape("vault light lenses", Finish::Iron, |brush| {
        let (rim, crown) = (top - 0.006, top - 0.005);
        for lens in lens_centres() {
            let cell = centre + lens;
            let edge: [Vec3; 8] = std::array::from_fn(|k| {
                let (sin, cos) = (TAU * k as f32 / 8.).sin_cos();
                point(cell + Vec2::new(cos, -sin) * (LENS_RADIUS_M + 0.0005), rim)
            });
            for k in 0..8 {
                brush.triangle([point(cell, crown), edge[k], edge[(k + 1) % 8]], LENS_GLASS);
            }
            for k in 1..7 {
                brush.triangle([edge[0], edge[k + 1], edge[k]], LENS_GLASS);
            }
        }
    });
}

/// Linear luminance of the pavement glass seen square on, over a square pixel
/// `pixel_m` wide centred `at` metres from the middle of the insert.
///
/// Lenses under 2 px across give way to one opaque patch of the same mean, so
/// they cannot shimmer. Larger ones resolve with a one-pixel soft rim. The
/// facade meshes are static and pick up no camera, so nothing draws from this
/// yet. It states the fallback that a later surface pass must match.
#[cfg_attr(not(test), expect(dead_code))]
fn pavement_glass_luminance(at: Vec2, pixel_m: f32) -> f32 {
    let [stone, iron, glass] = [STONES[0], IRON, LENS_GLASS].map(luminance);
    let half = LENS_PITCH_M * Vec2::new(1., 2.);
    // The share of the pixel over the insert.
    let span = (at + pixel_m / 2.).min(half) - (at - pixel_m / 2.).max(-half);
    let insert = span.max(Vec2::ZERO).element_product() / (pixel_m * pixel_m);
    // A circle of the eight-sided lens's area.
    let radius = LENS_RADIUS_M * (8f32.sqrt() / PI).sqrt();
    let lenses = if 2. * radius / pixel_m < 2. {
        insert * 8. * PI * radius * radius / (4. * half.element_product())
    } else {
        // The soft rim adds area, so the disk draws that much smaller.
        let drawn = (radius * radius - pixel_m * pixel_m / 12.).sqrt();
        lens_centres()
            .iter()
            .map(|lens| (0.5 + (drawn - at.distance(*lens)) / pixel_m).clamp(0., 1.))
            .sum()
    };
    stone + (iron - stone) * insert + (glass - iron) * lenses
}

#[cfg_attr(not(test), expect(dead_code))]
fn luminance(rgb: u32) -> f32 {
    let [_, r, g, b] = rgb.to_be_bytes();
    Color::srgb_u8(r, g, b).to_linear().luminance()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use bevy::mesh::VertexAttributeValues;
    use elnath_core::{Region, RegionId, WorldBundle};
    use std::{collections::HashMap, sync::OnceLock};

    pub(crate) const TOLERANCE_M: f32 = 1e-4;
    pub(crate) const HEAD_ROOM_M: f32 = 2.3;

    pub(crate) fn bundles() -> &'static [WorldBundle] {
        static BUNDLES: OnceLock<Vec<WorldBundle>> = OnceLock::new();
        BUNDLES.get_or_init(|| {
            // Independent seeds, so generate them on a few threads.
            let bundles: Vec<_> = std::thread::scope(|scope| {
                let batches: Vec<_> = (0..4)
                    .map(|batch| {
                        scope.spawn(move || {
                            (batch * 16..batch * 16 + 16)
                                .map(|seed| {
                                    elnath_worldgen::generate(RegionId { seed, x: 0, z: 0 })
                                        .unwrap()
                                })
                                .collect::<Vec<_>>()
                        })
                    })
                    .collect();
                batches
                    .into_iter()
                    .flat_map(|batch| batch.join().unwrap())
                    .collect()
            });
            assert_eq!(bundles.len(), 64);
            bundles
        })
    }

    fn regions() -> impl Iterator<Item = &'static Region> {
        bundles().iter().map(|bundle| &bundle.region)
    }

    pub(crate) fn houses() -> impl Iterator<Item = &'static Building> {
        regions().flat_map(|r| &r.settlement.buildings)
    }

    pub(crate) fn vectors(mesh: &Mesh, attribute: bevy::mesh::MeshVertexAttribute) -> Vec<Vec3> {
        mesh.attribute(attribute)
            .unwrap()
            .as_float3()
            .unwrap()
            .iter()
            .map(|&v| Vec3::from_array(v))
            .collect()
    }

    fn triangles(mesh: &Mesh) -> Vec<[Vec3; 3]> {
        assert!(mesh.indices().is_none());
        let points = vectors(mesh, Mesh::ATTRIBUTE_POSITION);
        assert!(!points.is_empty() && points.len().is_multiple_of(3));
        points.as_chunks::<3>().0.to_vec()
    }

    // Vertices closer than the tolerance share an index, even across a cell edge.
    #[derive(Default)]
    struct Weld {
        cells: HashMap<IVec3, Vec<usize>>,
        points: Vec<Vec3>,
    }

    impl Weld {
        fn index(&mut self, p: Vec3) -> usize {
            const CELL_M: f32 = 0.01;
            let cell = |p: Vec3| (p / CELL_M).floor().as_ivec3();
            let margin = Vec3::splat(TOLERANCE_M);
            let (lo, hi) = (cell(p - margin), cell(p + margin));
            for x in lo.x..=hi.x {
                for y in lo.y..=hi.y {
                    for z in lo.z..=hi.z {
                        let near = self.cells.get(&IVec3::new(x, y, z));
                        if let Some(&i) = near
                            .into_iter()
                            .flatten()
                            .find(|&&i| self.points[i].distance(p) <= TOLERANCE_M)
                        {
                            return i;
                        }
                    }
                }
            }
            self.points.push(p);
            self.cells
                .entry(cell(p))
                .or_default()
                .push(self.points.len() - 1);
            self.points.len() - 1
        }
    }

    // Signed volume in cubic metres, or the first edge without one opposite.
    pub(crate) fn volume(mesh: &Mesh) -> Result<f32, String> {
        let mut weld = Weld::default();
        let mut edges: HashMap<(usize, usize), u32> = HashMap::new();
        let mut volume = 0.;
        for triangle in triangles(mesh) {
            let [a, b, c] = triangle;
            volume += a.dot(b.cross(c)) / 6.;
            let [i, j, k] = triangle.map(|p| weld.index(p));
            for edge in [(i, j), (j, k), (k, i)] {
                *edges.entry(edge).or_default() += 1;
            }
        }
        for (&(a, b), &count) in &edges {
            if count != 1 || edges.get(&(b, a)) != Some(&1) {
                return Err(format!("{} -> {}", weld.points[a], weld.points[b]));
            }
        }
        Ok(volume)
    }

    fn at(house: &Building, x_mm: i32, y_mm: i32, z_mm: i32) -> Building {
        let mut house = house.clone();
        house.base.0 = [x_mm, y_mm, z_mm];
        house
    }

    fn vertices(parts: &[Part]) -> usize {
        parts.iter().map(|part| part.mesh.count_vertices()).sum()
    }

    #[test]
    fn a_cell_edge_belongs_to_one_block_on_both_sides_of_zero() {
        let house = houses().next().unwrap();
        for (a, b, together) in [
            (0, 15_999, true),
            (15_999, 16_000, false),
            (16_000, 31_999, true),
            (-1, 0, false),
            (-16_000, -1, true),
            (-16_001, -16_000, false),
        ] {
            for swap in [false, true] {
                let place = |mm| {
                    if swap {
                        at(house, 0, 0, mm)
                    } else {
                        at(house, mm, 0, 0)
                    }
                };
                let count = blocks(&[place(a), place(b)]).len();
                assert_eq!(count == 1, together, "{a} {b} {swap}");
            }
        }
        assert!(blocks(&[]).is_empty());
    }

    #[test]
    fn a_lone_house_keeps_its_own_origin_and_mesh() {
        let house = houses().next().unwrap();
        let [block] = &blocks(std::slice::from_ref(house))[..] else {
            panic!("one house, one block");
        };
        assert_eq!(block.anchor, Vec3::from_array(house.base.metres()));
        assert_eq!(block.reach_m, 0.);
        let [windows] = &block.windows[..] else {
            panic!("one house, one set of windows");
        };
        let alone = Facade::build(house);
        for (ours, glass, theirs) in [
            (&block.facade.near, &windows.glass.near, &alone.near),
            (&block.facade.far, &windows.glass.far, &alone.far),
        ] {
            // Glass is the last finish, so the order holds.
            let ours: Vec<_> = ours.iter().chain(glass).collect();
            assert_eq!(ours.len(), theirs.len());
            for (a, b) in ours.into_iter().zip(theirs) {
                assert_eq!((a.finish, a.min_y_m), (b.finish, b.min_y_m));
                let points = |part: &Part| vectors(&part.mesh, Mesh::ATTRIBUTE_POSITION);
                assert_eq!(points(a), points(b));
            }
        }
    }

    #[test]
    fn neighbours_in_one_cell_draw_once_per_finish_and_stay_put() {
        let mut all = houses();
        let a = at(all.next().unwrap(), -14_000, 500, -15_000);
        let b = at(all.next().unwrap(), -2_000, 2_500, -1_000);
        let pair = [a, b];
        let [block] = &blocks(&pair)[..] else {
            panic!("both bases share the cell from -16 m to 0");
        };
        assert_eq!(block.anchor, Vec3::new(-8., 1.5, -8.));
        for house in &pair {
            let base = Vec3::from_array(house.base.metres());
            assert!(base.distance(block.anchor) <= block.reach_m + 1e-4);
        }
        let apart = pair.each_ref().map(Facade::build);
        for (merged, parts) in [
            (&block.facade.near, apart.each_ref().map(|f| &f.near)),
            (&block.facade.far, apart.each_ref().map(|f| &f.far)),
        ] {
            let mut finishes: Vec<_> = merged.iter().map(|part| part.name).collect();
            finishes.dedup();
            assert_eq!(finishes.len(), merged.len());
            assert!(merged.len() < parts[0].len() + parts[1].len());
            assert!(merged.iter().all(|part| part.finish != Finish::Glass));
            for part in merged {
                // Every vertex lies where its own house put it, in order.
                let mut expected = Vec::new();
                for (house, parts) in pair.iter().zip(parts) {
                    let base = Vec3::from_array(house.base.metres());
                    for own in parts.iter().filter(|own| own.finish == part.finish) {
                        let points = vectors(&own.mesh, Mesh::ATTRIBUTE_POSITION);
                        expected.extend(points.into_iter().map(|p| base + p));
                    }
                }
                let drawn = vectors(&part.mesh, Mesh::ATTRIBUTE_POSITION);
                assert_eq!(drawn.len(), expected.len());
                for (p, q) in drawn.into_iter().zip(expected) {
                    assert!((block.anchor + p).distance(q) < 1e-3);
                }
            }
        }
    }

    /// room.wesl measures from the entity's origin and reads its footprint, and
    /// glass keeps one origin at both levels so its own crossfade stays exact.
    #[test]
    fn windows_keep_their_own_house_when_its_walls_join_a_block() {
        let mut all = houses();
        let pair = [
            at(all.next().unwrap(), -14_000, 500, -15_000),
            at(all.next().unwrap(), -2_000, 2_500, -1_000),
        ];
        let [block] = &blocks(&pair)[..] else {
            panic!("both bases share the cell from -16 m to 0");
        };
        assert_eq!(block.windows.len(), pair.len());
        for (windows, house) in block.windows.iter().zip(&pair) {
            assert_eq!(windows.base, Vec3::from_array(house.base.metres()));
            assert_eq!(windows.size_mm, house.size_mm);
            let own = Facade::build(house);
            for (ours, theirs) in [
                (&windows.glass.near, &own.near),
                (&windows.glass.far, &own.far),
            ] {
                let [ours] = &ours[..] else {
                    panic!("one glass mesh for each level");
                };
                let theirs = theirs.iter().find(|p| p.finish == Finish::Glass).unwrap();
                assert_eq!(ours.finish, Finish::Glass);
                let points = |part: &Part| vectors(&part.mesh, Mesh::ATTRIBUTE_POSITION);
                assert_eq!(points(ours), points(theirs));
            }
            let rooms = |parts: &[Part]| parts[0].mesh.contains_attribute(Mesh::ATTRIBUTE_UV_1);
            assert!(rooms(&windows.glass.near) && !rooms(&windows.glass.far));
        }
    }

    #[test]
    fn blocks_cover_every_settlement_once_within_a_cell() {
        let (mut homes, mut merged, mut before, mut after) = (0, 0, 0, 0);
        for region in regions() {
            let houses = &region.settlement.buildings;
            let blocks = blocks(houses);
            let alone: Vec<_> = houses.iter().map(Facade::build).collect();
            let drawn = || {
                blocks.iter().flat_map(|block| {
                    let glass = block.windows.iter().map(|windows| &windows.glass);
                    std::iter::once(&block.facade).chain(glass)
                })
            };
            assert_eq!(
                drawn().map(|f| vertices(&f.near)).sum::<usize>(),
                alone.iter().map(|f| vertices(&f.near)).sum::<usize>(),
            );
            assert_eq!(
                drawn().map(|f| vertices(&f.far)).sum::<usize>(),
                alone.iter().map(|f| vertices(&f.far)).sum::<usize>(),
            );
            for block in &blocks {
                assert!(block.reach_m <= CELL_M, "{}", block.reach_m);
            }
            homes += houses.len();
            merged += houses.len() - blocks.len();
            before += alone.iter().map(|f| f.near.len()).sum::<usize>();
            after += drawn().map(|f| f.near.len()).sum::<usize>();
        }
        assert!(after <= before);
        println!("{homes} houses, {merged} merged away, near draws {before} to {after}");
    }

    #[test]
    fn facade_normals_are_unit_and_finite() {
        for house in houses() {
            let Facade { near, far } = Facade::build(house);
            for part in near.iter().chain(&far) {
                let triangles = triangles(&part.mesh);
                let count = triangles.len() * 3;
                let normals = vectors(&part.mesh, Mesh::ATTRIBUTE_NORMAL);
                assert_eq!(normals.len(), count);
                assert!(normals.iter().all(|n| (n.length() - 1.).abs() < 1e-4));
                let Some(VertexAttributeValues::Float32x4(colors)) =
                    part.mesh.attribute(Mesh::ATTRIBUTE_COLOR)
                else {
                    panic!("{} has no colours", part.name)
                };
                assert_eq!(colors.len(), count);
                assert!(colors.iter().flatten().all(|c| (0. ..=1.).contains(c)));
                for ([a, b, c], normals) in triangles.iter().zip(normals.as_chunks::<3>().0) {
                    assert!(a.is_finite() && b.is_finite() && c.is_finite());
                    let cross = (b - a).cross(c - a);
                    assert!(cross.length() / 2. >= 1e-8, "{} sliver at {a}", part.name);
                    assert!(normals.iter().all(|n| n.dot(cross) > 0.));
                }
            }
        }
    }

    #[test]
    fn facade_parts_are_watertight() {
        for house in houses() {
            for part in pieces(house) {
                // Panes are thin closed solids, so glass gets no exemption.
                match volume(&part.mesh) {
                    Ok(volume) => assert!(volume > 0., "{} is inside out", part.name),
                    Err(edge) => panic!("{:?} {} is open at {edge}", house.id, part.name),
                }
            }
        }
        let mut open = Brush::default();
        open.triangle([Vec3::ZERO, Vec3::X, Vec3::Y], WOOD);
        assert!(volume(&open.finish()).is_err());
    }

    #[test]
    fn facade_walls_match_the_collider() {
        for house in houses() {
            let base = Vec3::from_array(house.base.metres()).xz();
            let half = Vec2::new(house.size_mm[0] as f32, house.size_mm[2] as f32) / 2000.;
            let (mut lo, mut hi) = (Vec2::INFINITY, Vec2::NEG_INFINITY);
            for part in pieces(house).iter().filter(|part| part.name == "wall") {
                for p in triangles(&part.mesh).as_flattened() {
                    lo = lo.min(base + p.xz());
                    hi = hi.max(base + p.xz());
                }
            }
            assert!((lo - (base - half)).abs().max_element() <= 1e-3);
            assert!((hi - (base + half)).abs().max_element() <= 1e-3);
        }
    }

    pub(crate) fn bounds(part: &Part) -> [Vec3; 2] {
        triangles(&part.mesh)
            .as_flattened()
            .iter()
            .fold([Vec3::INFINITY, Vec3::NEG_INFINITY], |[lo, hi], &p| {
                [lo.min(p), hi.max(p)]
            })
    }

    #[test]
    fn tall_walls_get_two_storeys_and_low_ones_an_attic() {
        let mut seen = HashMap::new();
        for house in houses() {
            let h = wall_height(house);
            let two = two_storeys(house);
            assert_eq!(two, h >= 4.3 || house.kind == BuildingKind::Forge);
            *seen.entry((format!("{:?}", house.kind), two)).or_insert(0) += 1;
            let parts = pieces(house);
            let named = |name: &str| -> Vec<[Vec3; 2]> {
                let parts = parts.iter().filter(|part| part.name == name);
                parts.map(bounds).collect()
            };
            assert_eq!(named("gablet").is_empty(), two);
            assert_eq!(named("oriel").is_empty(), !two);
            assert_eq!(named("window sills").len(), if two { 7 } else { 4 });
            assert_eq!(named("room floor").len(), if two { 9 } else { 4 });
            for name in ["surrounds", "keystones", "shutters", "room back", "shelves"] {
                for [_, hi] in named(name) {
                    assert!(hi.y <= h - CORNICE_DROP_M, "{name} meets the cornice");
                }
            }
            let front = house.size_mm[2] as f32 / 2000.;
            if !two {
                assert!(named("string course").is_empty() && named("balcony rail").is_empty());
                continue;
            }
            let near = |a: f32, b: f32| (a - b).abs() <= TOLERANCE_M;
            let [[lo, hi]] = named("string course")[..] else {
                panic!("one string course")
            };
            assert!(near((lo.y + hi.y) / 2., 2.4));
            let bay = named("oriel");
            let reach = bay.iter().map(|b| b[1].z).fold(0., f32::max);
            assert!(near(reach - front, 0.45) && bay.iter().all(|b| b[0].y >= HEAD_ROOM_M));

            let [[_, deck]] = named("balcony deck")[..] else {
                panic!("one deck")
            };
            assert!(near(deck.z - front, 0.6));
            let rail = named("balcony rail");
            assert!(near(
                rail.iter().map(|b| b[1].y).fold(0., f32::max) - deck.y,
                0.95
            ));
            // Uprights along the street edge, without the two corner posts.
            let mut posts: Vec<_> = rail
                .iter()
                .filter(|[lo, hi]| hi.x - lo.x < 0.02 && near((lo.z + hi.z) / 2., deck.z - 0.015))
                .map(|[lo, hi]| (lo.x + hi.x) / 2.)
                .collect();
            posts.sort_by(f32::total_cmp);
            assert_eq!(posts.len(), 11);
            assert!(posts.windows(2).all(|x| near(x[1] - x[0], 0.11)));
        }
        println!("{seen:?}");
        assert_eq!(seen.len(), 3, "both cottage heights and the forge");
    }

    #[test]
    fn front_pane_rectangles_bound_the_actual_glass() {
        for house in houses() {
            let front = house.size_mm[2] as f32 / 2000.;
            let parts = pieces(house);
            let glass: Vec<_> = parts
                .iter()
                .filter(|part| part.name == "window panes")
                .map(bounds)
                .collect();
            let panes = front_panes(house);
            let count = if two_storeys(house) { 4 } else { 2 };
            for (i, [x0, y0, x1, y1]) in panes.into_iter().enumerate() {
                if i >= count {
                    assert_eq!([x0, y0, x1, y1], [0.; 4]);
                    continue;
                }
                assert!(x1 > x0 && y1 > y0, "{panes:?}");
                let close = |a: f32, b: f32| (a - b).abs() < 1e-3;
                assert!(
                    glass.iter().any(|[lo, hi]| close(lo.x, x0)
                        && close(lo.y, y0)
                        && close(hi.x, x1)
                        && close(hi.y, y1)
                        && hi.z < front),
                    "pane {i} of {panes:?} has no glass"
                );
            }
        }
    }

    #[test]
    fn windows_open_into_lit_rooms() {
        for house in houses() {
            let parts = pieces(house);
            let solid: Vec<_> = parts
                .iter()
                .filter(|part| part.name == "wall")
                .map(bounds)
                .collect();
            let half = Vec2::new(house.size_mm[0] as f32, house.size_mm[2] as f32) / 2000.;
            for floor in parts.iter().filter(|part| part.name == "room floor") {
                let [lo, hi] = bounds(floor);
                // Head height above the boards, below every arch.
                let eye = ((lo + hi) / 2.).with_y(hi.y + 0.15);
                let inside = |[lo, hi]: &[Vec3; 2]| eye.cmpgt(*lo).all() && eye.cmplt(*hi).all();
                assert!(!solid.iter().any(inside), "a wall fills the room at {eye}");
                // Oriel rooms project past the wall. The rest sit behind it.
                let depth = (half - eye.xz().abs()).min_element();
                assert!(depth > 0.1 || eye.z > half.y, "{depth} deep at {eye}");
                let lit = parts.iter().filter(|part| part.name == "window panes");
                assert!(
                    lit.map(bounds).any(|[lo, hi]| {
                        let gap = (lo - eye).max(eye - hi).max(Vec3::ZERO);
                        gap.length() < WINDOW_RECESS_M / 2.
                    }),
                    "no light behind {eye}"
                );
            }
        }
    }

    #[test]
    fn facade_overhangs_stay_bounded() {
        const PORTED: [&str; 11] = [
            "porch hood",
            "porch trim",
            "porch lamp",
            "steps",
            "boot scraper",
            "scraper residue",
            "vault light frame",
            "vault light lenses",
            "flower box",
            "flower box leaves",
            "flower box blooms",
        ];
        for house in houses() {
            let half = Vec2::new(house.size_mm[0] as f32, house.size_mm[2] as f32) / 2000.;
            let past = |p: Vec3| (p.xz().abs() - half).max_element();
            for part in pieces(house) {
                let ported = PORTED.contains(&part.name);
                for [a, b, c] in triangles(&part.mesh) {
                    for (p, q) in [(a, b), (b, c), (c, a)] {
                        // A slope through head height answers to both limits there.
                        let mut points = vec![p];
                        if (p.y < HEAD_ROOM_M) != (q.y < HEAD_ROOM_M) {
                            let cut = p.lerp(q, (HEAD_ROOM_M - p.y) / (q.y - p.y));
                            points.push(cut.with_y(HEAD_ROOM_M));
                        }
                        for point in points {
                            let reach = past(point) - TOLERANCE_M;
                            if point.y >= HEAD_ROOM_M {
                                assert!(reach <= EAVE_M, "{} {reach}", part.name);
                            }
                            if point.y <= HEAD_ROOM_M && !ported {
                                assert!(reach <= 0.15, "{} {reach}", part.name);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn near_room_spans_preserve_both_batches_and_exclude_unrelated_glass() {
        let mut totals = [0usize; 3];
        let mut kinds = [0; 3];
        for house in houses() {
            let parts = pieces(house);
            let facade = Facade::build(house);
            let two = two_storeys(house);
            kinds[if house.kind == BuildingKind::Forge {
                2
            } else {
                usize::from(two)
            }] += 1;
            for (near, actual, original) in [
                (true, &facade.near, batch(parts.iter())),
                (
                    false,
                    &facade.far,
                    batch(distant(&parts, assemble(house).1.as_ref())),
                ),
            ] {
                assert_eq!(actual.len(), original.len());
                totals[0] += actual.len();
                for (part, old) in actual.iter().zip(original) {
                    assert_eq!(part.finish, old.finish);
                    let count = old.mesh.count_vertices();
                    assert_eq!(part.mesh.count_vertices(), count);
                    assert_eq!(
                        part.mesh
                            .attribute(Mesh::ATTRIBUTE_POSITION)
                            .unwrap()
                            .as_float3(),
                        old.mesh
                            .attribute(Mesh::ATTRIBUTE_POSITION)
                            .unwrap()
                            .as_float3()
                    );
                    totals[1] += count / 3;
                    let uv = part.mesh.attribute(Mesh::ATTRIBUTE_UV_1);
                    if !near || part.finish != Finish::Glass {
                        assert!(uv.is_none());
                        continue;
                    }
                    let Some(VertexAttributeValues::Float32x2(spans)) = uv else {
                        panic!("missing glass spans")
                    };
                    assert_eq!(spans.len(), count);
                    totals[2] += spans.len();
                    let [w, _, d] = house.size_mm.map(|mm| mm as f32 / 2000.);
                    let h = wall_height(house);
                    let mut counts = [0; 5];
                    let mut remaining = spans.as_slice();
                    for solid in parts.iter().filter(|part| part.finish == Finish::Glass) {
                        let [lo, hi] = bounds(solid);
                        let (index, expected) = match solid.name {
                            "porch lamp" => (0, [0.; 2]),
                            "door fanlight" => (1, [0.; 2]),
                            "window panes" if lo.y > h => (2, [0.; 2]),
                            "window panes" if hi.y < 2.40 => (3, [0.26, 2.40]),
                            "window panes" => (4, [2.40, h - 0.20]),
                            other => panic!("unexpected glass {other}"),
                        };
                        if index >= 3 {
                            let reach = if index == 4 { 0.45 } else { 0. };
                            assert!(lo.cmpgt(Vec3::new(-w, expected[0], -d)).all());
                            assert!(hi.cmplt(Vec3::new(w, expected[1], d + reach)).all());
                        }
                        counts[index] += 1;
                        let (span, rest) = remaining.split_at(solid.mesh.count_vertices());
                        assert!(span.iter().all(|&pair| pair == expected));
                        remaining = rest;
                    }
                    assert!(remaining.is_empty());
                    assert_eq!(
                        counts,
                        if two {
                            [1, 1, 0, 4, 8]
                        } else {
                            [1, 1, 1, 4, 0]
                        }
                    );
                }
            }
        }
        assert!(kinds.iter().all(|&n| n > 0));
        println!(
            "cottages (low, tall), forges: {kinds:?}; unchanged entities, triangles and new UV pairs: {totals:?}"
        );
    }

    #[test]
    fn facade_is_deterministic_and_batched() {
        let bytes = |facade: &Facade| -> Vec<Vec<u8>> {
            facade
                .near
                .iter()
                .chain(&facade.far)
                .map(|part| part.mesh.create_packed_vertex_buffer_data())
                .collect()
        };
        let count = |parts: &[Part]| -> usize {
            parts
                .iter()
                .map(|part| part.mesh.count_vertices() / 3)
                .sum()
        };
        let mut budgets: HashMap<String, [usize; 6]> = HashMap::new();
        for house in houses() {
            let first = Facade::build(house);
            assert_eq!(bytes(&first), bytes(&Facade::build(house)));
            let mut moved = house.clone();
            moved.base.0[0] += 7000;
            assert_eq!(bytes(&first), bytes(&Facade::build(&moved)));

            for parts in [&first.near, &first.far] {
                assert!(parts.len() <= Finish::ALL.len());
                for (i, part) in parts.iter().enumerate() {
                    assert!(parts[..i].iter().all(|other| other.finish != part.finish));
                    let low = vectors(&part.mesh, Mesh::ATTRIBUTE_POSITION)
                        .iter()
                        .fold(f32::INFINITY, |low, p| low.min(p.y));
                    assert_eq!(part.min_y_m, low);
                }
            }
            let (near, far) = (count(&first.near), count(&first.far));
            assert!(near <= 12_000, "{near} near triangles");
            assert!(
                far < near / 2,
                "{far} of {near} triangles stay in the far mesh"
            );
            let total: usize = pieces(house)
                .iter()
                .map(|part| part.mesh.count_vertices() / 3)
                .sum();
            assert_eq!(near, total, "batching dropped a part");
            let range = budgets.entry(format!("{:?}", house.kind)).or_insert([
                usize::MAX,
                0,
                usize::MAX,
                0,
                0,
                0,
            ]);
            *range = [
                range[0].min(near),
                range[1].max(near),
                range[2].min(far),
                range[3].max(far),
                range[4].max(first.near.len()),
                range[5].max(first.far.len()),
            ];
        }
        println!("{} houses", houses().count());
        for (kind, [near_lo, near_hi, far_lo, far_hi, near, far]) in budgets {
            println!(
                "{kind}: near {near} entities {near_lo}..={near_hi} tris, far {far} entities {far_lo}..={far_hi} tris"
            );
        }
    }

    #[test]
    fn every_distant_name_is_a_real_part() {
        let names: Vec<_> = houses().flat_map(pieces).map(|part| part.name).collect();
        for name in DISTANT {
            assert!(names.contains(&name), "{name}");
        }
    }

    // The treads use a fixed rise instead of sampling terrain.
    #[test]
    fn porches_stand_on_graded_ground() {
        for region in regions() {
            let side = usize::from(region.side);
            for house in &region.settlement.buildings {
                let [x, y, z] = house.base.0;
                let porch = [x, z + house.size_mm[2] as i32 / 2 + 900];
                let [x, z] = porch.map(|mm| (mm / region.spacing_mm as i32) as usize);
                for i in [0, 1, side, side + 1].map(|n| z * side + x + n) {
                    assert_eq!(region.heights_mm[i], y, "{:?}", house.id);
                }
            }
        }
    }

    #[test]
    fn exported_roof_and_porch_constants_are_consistent_with_geometry() {
        const {
            assert!(EAVE_M.is_finite() && EAVE_M > 0.);
            assert!(ROOF_SLAB_RATIO.is_finite() && ROOF_SLAB_RATIO > 0.05 && ROOF_SLAB_RATIO < 0.3);
            assert!(
                ROOF_EAVE_SLATE_OVERHANG_M.is_finite()
                    && ROOF_EAVE_SLATE_OVERHANG_M > 0.
                    && ROOF_EAVE_SLATE_OVERHANG_M < EAVE_M
            );
            assert!(ROOF_EAVE_SLATE_THICKNESS_M.is_finite() && ROOF_EAVE_SLATE_THICKNESS_M > 0.);
            assert!(PORCH_HOOD_HALF_WIDTH_M > 0. && PORCH_HOOD_DEPTH_M > 0.);
            assert!(PORCH_HOOD_BASE_Y_M < PORCH_HOOD_EAVE_Y_M);
            assert!(PORCH_HOOD_EAVE_Y_M < PORCH_HOOD_PEAK_Y_M);
            assert!(WINDOW_RECESS_M > 0. && DOOR_RECESS_M > 0.);
        }
        assert_eq!(ROOF_PROFILE_UPPER[0], (0.5, 0.));
        assert_eq!(ROOF_PROFILE_UPPER[2], (0., 1.));
        assert_eq!(ROOF_PROFILE_UPPER[4], (-0.5, 0.));

        let house = houses().next().expect("at least one generated house");
        let [w, _, d] = house.size_mm.map(|mm| mm as f32 / 1000.);
        let half_w = w / 2.;
        let front = d / 2.;
        let h = wall_height(house);
        assert!(h.is_finite() && h > PORCH_HOOD_PEAK_Y_M);

        let parts = pieces(house);
        let roof_max_x = parts
            .iter()
            .filter(|part| part.name == "roof")
            .map(|part| bounds(part)[1].x)
            .fold(f32::NEG_INFINITY, f32::max);
        let slates_max_x = parts
            .iter()
            .filter(|part| part.name == "slate courses")
            .map(|part| bounds(part)[1].x)
            .fold(f32::NEG_INFINITY, f32::max);
        // Overhanging slate eave extends crisply past the recessed roof fascia.
        assert!(slates_max_x > roof_max_x + ROOF_EAVE_SLATE_OVERHANG_M * 0.5);
        assert!(slates_max_x <= half_w + EAVE_M + TOLERANCE_M);

        let hood = parts
            .iter()
            .filter(|part| part.name == "porch hood" && part.finish == Finish::Slate)
            .map(bounds)
            .next()
            .expect("slate porch hood");
        assert!((hood[1].x - PORCH_HOOD_HALF_WIDTH_M).abs() < TOLERANCE_M);
        assert!((hood[1].z - (front + PORCH_HOOD_DEPTH_M)).abs() < TOLERANCE_M);
        assert!((hood[0].y - PORCH_HOOD_BASE_Y_M).abs() < TOLERANCE_M);
        assert!((hood[1].y - PORCH_HOOD_PEAK_Y_M).abs() < TOLERANCE_M);
    }

    #[test]
    fn doors_and_windows_have_positive_recessed_aperture_depth_and_stone_trim() {
        for house in houses().take(12) {
            let front = house.size_mm[2] as f32 / 2000.;
            let parts = pieces(house);

            // Recessed door leaf sits strictly behind the front wall plane (`z < front`).
            let door_panels: Vec<_> = parts
                .iter()
                .filter(|part| part.name == "door panels")
                .map(bounds)
                .collect();
            assert_eq!(door_panels.len(), 4);
            for [lo, hi] in &door_panels {
                let recess_depth = front - hi.z;
                assert!(recess_depth > 0.1, "door panel recess {recess_depth} m");
                assert!(lo.is_finite() && hi.is_finite());
            }

            // Stone door surround lines the recess and projects proud of the wall.
            let door_surround = parts
                .iter()
                .find(|part| part.name == "door surround")
                .map(bounds)
                .expect("door surround");
            assert!(door_surround[0].z < front - 0.2);
            assert!(door_surround[1].z > front + 0.05);

            // Entry arch voussoirs and proud central keystone sit beneath the porch hood.
            let voussoirs: Vec<_> = parts
                .iter()
                .filter(|part| part.name == "door voussoirs")
                .map(bounds)
                .collect();
            assert_eq!(voussoirs.len(), 6);
            let door_key = parts
                .iter()
                .find(|part| part.name == "door keystone")
                .map(bounds)
                .expect("door keystone");
            assert!(door_key[1].y < PORCH_HOOD_BASE_Y_M);
            assert!(door_key[1].z > voussoirs[0][1].z);

            // Front ground-floor window glazing bars sit strictly behind the wall face.
            let front_bars: Vec<_> = parts
                .iter()
                .filter(|part| part.name == "glazing bars")
                .map(bounds)
                .filter(|[lo, hi]| hi.y < 2.2 && lo.z > front - WINDOW_RECESS_M && hi.z < front)
                .collect();
            assert!(!front_bars.is_empty());
            for [_, hi] in front_bars {
                let recess_depth = front - hi.z;
                assert!(recess_depth > 0.08, "window sash recess {recess_depth} m");
            }

            // Window sills and arched lintels project proud of the wall without breaking bounds.
            let lintels = parts
                .iter()
                .filter(|part| part.name == "window lintels")
                .count();
            assert!(lintels >= 4);
        }
    }

    #[test]
    fn door_threshold_sits_strictly_above_step_plinth_and_wall_fill_top() {
        for house in houses().take(12) {
            let front = house.size_mm[2] as f32 / 2000.;
            let parts = pieces(house);
            let [threshold_lo, threshold_hi] = parts
                .iter()
                .find(|part| part.name == "door threshold")
                .map(bounds)
                .expect("door threshold");
            let plinth_top = parts
                .iter()
                .filter(|part| part.name == "plinth")
                .map(|part| bounds(part)[1].y)
                .fold(f32::NEG_INFINITY, f32::max);
            let wall_fill_top = parts
                .iter()
                .filter(|part| part.name == "wall")
                .flat_map(|part| vectors(&part.mesh, Mesh::ATTRIBUTE_POSITION))
                .filter(|p| {
                    p.x.abs() <= DOOR_OPENING_HALF_M + TOLERANCE_M
                        && p.z >= front - WINDOW_RECESS_M - TOLERANCE_M
                        && p.y <= 0.5
                })
                .fold(f32::NEG_INFINITY, |hi, p| hi.max(p.y));

            assert!(
                threshold_hi.y >= STEP_TOP_M + DOOR_THRESHOLD_PROUD_M - TOLERANCE_M,
                "threshold top {} must sit proud of STEP_TOP_M ({STEP_TOP_M})",
                threshold_hi.y
            );
            assert!(
                threshold_hi.y > plinth_top + 0.005,
                "threshold top {} coplanar with plinth top {plinth_top}",
                threshold_hi.y
            );
            assert!(
                threshold_hi.y > wall_fill_top + 0.005,
                "threshold top {} coplanar with portal wall fill top {wall_fill_top}",
                threshold_hi.y
            );
            assert!(
                threshold_lo.y > PLINTH_LEDGE_M + 0.01,
                "threshold bottom {} coplanar with plinth ledge {PLINTH_LEDGE_M}",
                threshold_lo.y
            );
        }
    }

    /// `house` moved to the first lot slot that draws each profile.
    pub(crate) fn dressed(house: &Building) -> [Building; 3] {
        Profile::ALL.map(|profile| {
            let mut house = house.clone();
            house.id.slot = (0..64)
                .find(|&slot| {
                    let id = LotId { slot, ..house.id };
                    Profile::of(variant(id)) == profile
                })
                .expect("every profile within 64 lots");
            house
        })
    }

    /// One house of each kind and storey count.
    fn samples() -> Vec<&'static Building> {
        let mut seen = HashMap::new();
        for house in houses() {
            let key = (format!("{:?}", house.kind), two_storeys(house));
            seen.entry(key).or_insert(house);
        }
        assert_eq!(seen.len(), 3);
        seen.into_values().collect()
    }

    /// Highest point of the mesh over evenly spaced lines across the street front.
    fn skyline(parts: &[Part], w: f32) -> Vec<f32> {
        const STEPS: i32 = 60;
        let edges: Vec<_> = parts
            .iter()
            .flat_map(|part| triangles(&part.mesh))
            .flat_map(|[a, b, c]| [(a, b), (b, c), (c, a)])
            .collect();
        (-STEPS..=STEPS)
            .map(|i| {
                let x = i as f32 / STEPS as f32 * (w / 2. + EAVE_M) * 0.98 + 0.0007;
                edges
                    .iter()
                    .filter(|(p, q)| (p.x < x) != (q.x < x))
                    .map(|(p, q)| p.lerp(*q, (x - p.x) / (q.x - p.x)).y)
                    .fold(f32::NEG_INFINITY, f32::max)
            })
            .collect()
    }

    #[test]
    fn three_facade_profiles_draw_distinct_skylines_near_and_far() {
        /// A step this tall covers several pixels at the LOD switch.
        const STEP_M: f32 = 0.2;
        /// Lines out of 121 that must differ, about a tenth of the frontage.
        const LINES: usize = 12;
        let mut drawn = HashMap::new();
        for house in houses() {
            *drawn.entry(Profile::of(variant(house.id))).or_insert(0) += 1;
        }
        println!("profiles across generated houses: {drawn:?}");
        assert_eq!(drawn.len(), 3);
        for house in samples() {
            let w = house.size_mm[0] as f32 / 1000.;
            let built = dressed(house).map(|house| Facade::build(&house));
            for far in [false, true] {
                let lines = built
                    .each_ref()
                    .map(|f| skyline(if far { &f.far } else { &f.near }, w));
                for (a, b) in [(0, 1), (1, 2), (2, 0)] {
                    let apart = lines[a]
                        .iter()
                        .zip(&lines[b])
                        .filter(|(a, b)| (*a - *b).abs() > STEP_M)
                        .count();
                    println!("{:?} far {far} {a}/{b}: {apart} lines differ", house.kind);
                    assert!(apart >= LINES, "{:?} {a}/{b} {apart}", house.kind);
                }
            }
        }
    }

    #[test]
    fn every_facade_profile_stays_in_budget() {
        for house in samples() {
            for (profile, house) in Profile::ALL.into_iter().zip(dressed(house)) {
                let Facade { near, far } = Facade::build(&house);
                let count = |parts: &[Part]| -> usize {
                    parts
                        .iter()
                        .map(|part| part.mesh.count_vertices() / 3)
                        .sum()
                };
                let (near_tris, far_tris) = (count(&near), count(&far));
                println!(
                    "{:?} two {} {profile:?}: near {near_tris} tris {} batches, far {far_tris} tris {} batches",
                    house.kind,
                    two_storeys(&house),
                    near.len(),
                    far.len()
                );
                assert!(near_tris <= 12_000 && far_tris < near_tris / 2);
                // Cottages have no brick, which the street's entity budget relies on.
                let most = Finish::ALL.len() - usize::from(house.kind != BuildingKind::Forge);
                assert!(near.len() <= most);
                assert!(far.iter().all(|part| part.finish != Finish::Iron));
            }
        }
    }

    /// Far vertices and batches of all generated houses on 190cb363, before the
    /// sign ironwork was split.
    const BASE_FAR: [usize; 2] = [3_954_912, 2_415];

    /// One cottage and one forge: the narrowest and widest window spacing.
    fn spacings() -> [(&'static Building, f32); 2] {
        let windows = |house: &Building| {
            let w = house.size_mm[0] as f32 / 1000.;
            (w * 0.31).min(w / 2. - 1.045)
        };
        let ordered = |a: &&Building, b: &&Building| windows(a).total_cmp(&windows(b));
        [
            houses().min_by(ordered).unwrap(),
            houses().max_by(ordered).unwrap(),
        ]
        .map(|house| (house, windows(house)))
    }

    /// The iron of one bay's sign, moved so the bay centre is at x = 0.
    fn sign(house: &Building, window_x: f32, side: f32) -> Vec<Vec<[Vec3; 3]>> {
        let shift = Vec3::new(side * window_x, 0., house.size_mm[2] as f32 / 2000.);
        pieces(house)
            .iter()
            .filter(|part| part.name == "shopfront trim" && part.min_y_m > 2.)
            .filter(|part| (bounds(part)[0].x + bounds(part)[1].x) * side > 0.)
            .map(|part| {
                let solid = triangles(&part.mesh).into_iter();
                solid.map(|t| t.map(|p| p - shift)).collect()
            })
            .collect()
    }

    /// Frontmost z of the solids on the line through `at`, if any covers it.
    fn front_z(solids: &[Vec<[Vec3; 3]>], at: Vec2) -> Option<f32> {
        solids
            .iter()
            .flatten()
            .filter_map(|&[a, b, c]| {
                let (ab, ac, p) = ((b - a).xy(), (c - a).xy(), at - a.xy());
                let area = ab.perp_dot(ac);
                if area <= 1e-9 {
                    return None;
                }
                let (u, v) = (p.perp_dot(ac) / area, ab.perp_dot(p) / area);
                (u >= 0. && v >= 0. && u + v <= 1.)
                    .then_some(a.z + u * (b.z - a.z) + v * (c.z - a.z))
            })
            .max_by(f32::total_cmp)
    }

    /// Whether two triangles lie in one plane and share some of its area.
    fn coplanar_overlap(a: [Vec3; 3], b: [Vec3; 3]) -> bool {
        let normal = (a[1] - a[0]).cross(a[2] - a[0]).normalize();
        if b.iter()
            .any(|&p| normal.dot(p - a[0]).abs() > TOLERANCE_M / 2.)
        {
            return false;
        }
        let (u, v) = normal.any_orthonormal_pair();
        let [a, b] = [a, b].map(|t| t.map(|p| Vec2::new(p.dot(u), p.dot(v))));
        // Separating axes: any edge normal with no shared extent.
        ![a, b].iter().any(|t| {
            (0..3).any(|i| {
                let axis = (t[(i + 1) % 3] - t[i]).perp().normalize();
                let [p, q] = [a, b].map(|t| {
                    let d = t.map(|p| p.dot(axis));
                    [d[0].min(d[1]).min(d[2]), d[0].max(d[1]).max(d[2])]
                });
                p[1].min(q[1]) - p[0].max(q[0]) <= TOLERANCE_M / 2.
            })
        })
    }

    fn retaining_lip(part: &Part) -> bool {
        part.name == "shopfront trim" && (0.65..0.71).contains(&part.min_y_m)
    }

    /// Bounds of an iron box, after checking that it is closed with its faces and
    /// normals pointing outward.
    fn closed_iron_box(part: &Part) -> [Vec3; 2] {
        assert_eq!(part.finish, Finish::Iron);
        assert!(volume(&part.mesh).unwrap() > 0.);
        let [lo, hi] = bounds(part);
        let centre = lo.midpoint(hi);
        let faces = triangles(&part.mesh);
        let normals = vectors(&part.mesh, Mesh::ATTRIBUTE_NORMAL);
        assert_eq!([faces.len(), normals.len()], [12, 36]);
        for ([a, b, c], ns) in faces.into_iter().zip(normals.as_chunks::<3>().0) {
            let outward = (b - a).cross(c - a).normalize();
            assert!(outward.dot(a - centre) > 0.);
            assert!(ns.iter().all(|n| n.dot(outward) > 0.9999));
        }
        [lo, hi]
    }

    #[test]
    fn cottage_retaining_lip_seats_in_the_left_riser_and_faces_outward() {
        for house in houses() {
            let front = front_openings(house);
            let mut kit = Kit::default();
            shopfronts(
                &mut kit,
                Transform::IDENTITY,
                front.window_x,
                house.kind == BuildingKind::Forge,
            );
            let mut lips = kit.0.iter().filter(|p| retaining_lip(p));
            if house.kind == BuildingKind::Forge {
                assert!(lips.next().is_none());
                continue;
            }
            let lip = lips.next().unwrap();
            assert!(lips.next().is_none());
            let [lo, hi] = closed_iron_box(lip);
            let centre = lo.midpoint(hi);

            let riser = named(&kit.0, "shopfronts")
                .find(|p| p.min_y_m < 0.3 && bounds(p)[1].x < 0.)
                .unwrap();
            let [base, top] = bounds(riser);
            assert!((lo.x - base.x - 0.04).abs() < TOLERANCE_M);
            assert!((top.x - hi.x - 0.04).abs() < TOLERANCE_M);
            assert!((top.z - lo.z - 0.002).abs() < TOLERANCE_M);
            assert!((hi.z - top.z - 0.028).abs() < TOLERANCE_M);
            assert!((top.y - hi.y - 0.018).abs() < TOLERANCE_M);
            assert!((hi.y - lo.y - 0.024).abs() < TOLERANCE_M);
            assert!(hi.x < -PORCH_HOOD_HALF_WIDTH_M - 0.03);
            assert!((centre.x + front.window_x).abs() < TOLERANCE_M);
            assert!(hi.x - centre.x < SHUTTER_OFFSET_M + 0.125);
            assert!(hi.y < front.ground[0].sill - TIEBACK_DROP_M - 0.02);
            for other in named(&kit.0, "shopfronts") {
                assert_eq!(meet([lo, hi], bounds(other)), std::ptr::eq(other, riser));
            }
        }
    }

    #[test]
    fn cottage_return_flap_seats_in_the_right_outer_panel_and_stays_clear() {
        let mut fitted = 0;
        for house in houses() {
            let parts = pieces(house);
            let flaps: Vec<_> = named(&parts, "return flap").collect();
            if house.kind == BuildingKind::Forge {
                assert!(flaps.is_empty());
                continue;
            }
            fitted += 1;
            let [plate, hinge] = flaps[..] else {
                panic!("{} flap solids", flaps.len());
            };

            let near = |a: f32, b: f32| (a - b).abs() < TOLERANCE_M;
            let boxes = [plate, hinge].map(closed_iron_box);
            let [[lo, hi], [bar_lo, bar_hi]] = boxes;
            assert!((hi - lo).abs_diff_eq(RETURN_FLAP_M.into(), TOLERANCE_M));
            assert!((bar_hi - bar_lo).abs_diff_eq(RETURN_FLAP_HINGE_M.into(), TOLERANCE_M));
            // The hinge bar lies inside the plate's outline, 1 mm into its face.
            assert!(near(bar_lo.x - lo.x, 0.014) && near(hi.x - bar_hi.x, 0.014));
            assert!(near(hi.y - bar_hi.y, 0.004));
            assert!(near(hi.z - bar_lo.z, 0.001));

            // The outermost panel of the right bay holds the plate alone.
            let panel = named(&parts, "shopfronts")
                .filter(|p| (0.34..0.36).contains(&p.min_y_m))
                .max_by(|a, b| bounds(a)[1].x.total_cmp(&bounds(b)[1].x))
                .unwrap();
            let [base, top] = bounds(panel);
            assert!(top.x - base.x >= RETURN_FLAP_PANEL_MIN_M);
            assert!(lo.x - base.x > 0.019 && near(lo.x - base.x, top.x - hi.x));
            assert!(near(lo.y - base.y, 0.108) && near(top.y - hi.y, 0.108));
            assert!(near(top.z - lo.z, 0.001) && near(hi.z - top.z, 0.005));
            assert!(near(bar_hi.z - top.z, 0.010));
            let riser = named(&parts, "shopfronts")
                .find(|p| p.min_y_m < 0.3 && bounds(p)[0].x > 0.)
                .unwrap();
            assert!(lo.z > bounds(riser)[1].z);
            let lip = parts.iter().find(|p| retaining_lip(p)).unwrap();
            assert!(bounds(lip)[1].x < 0. && lo.x > 0.);

            // No triangle of any other part enters either solid's box.
            for other in &parts {
                if [plate, hinge, panel]
                    .iter()
                    .any(|p| std::ptr::eq(*p, other))
                {
                    continue;
                }
                for [a, b, c] in triangles(&other.mesh) {
                    let reach = [a.min(b).min(c), a.max(b).max(c)];
                    assert!(!boxes.iter().any(|&b| meet(b, reach)), "{}", other.name);
                }
            }
        }
        assert_eq!(fitted, 303);
    }

    #[test]
    fn facade_sign_repairs_leave_the_far_mesh_and_batches_alone() {
        let mut far = [0, 0];
        let mut totals = [[0usize; 6]; 2];
        for house in houses() {
            let (parts, tread) = assemble(house);
            let facade = Facade::build(house);
            let forge = house.kind == BuildingKind::Forge;
            let flap = |part: &Part| part.name == "return flap";
            let before = batch(parts.iter().filter(|p| !flap(p)));
            let bare = batch(parts.iter().filter(|p| !flap(p) && !retaining_lip(p)));
            let near = vertices(&facade.near);
            let [flap_tris, lip_tris] = if forge { [0, 0] } else { [24, 12] };
            assert_eq!(near, vertices(&before) + 3 * flap_tris);
            assert_eq!(vertices(&before), vertices(&bare) + 3 * lip_tris);
            assert!(near <= 12_000 * 3);
            let finishes = |parts: &[Part]| parts.iter().map(|p| p.finish).collect::<Vec<_>>();
            assert_eq!(finishes(&before), finishes(&facade.near));
            assert_eq!(finishes(&bare), finishes(&facade.near));
            let row = &mut totals[usize::from(forge)];
            for (sum, value) in row.iter_mut().zip([
                1,
                vertices(&before),
                near,
                before.len(),
                vertices(&facade.far),
                facade.far.len(),
            ]) {
                *sum += value;
            }
            let trim = |part: &Part| part.name == "shopfront trim" || flap(part);
            let plain = || parts.iter().filter(|part| !trim(part));
            let expected = batch(distant(&parts, tread.as_ref()).filter(|part| !trim(part)));
            assert_eq!(facade.far.len(), expected.len());
            for (a, b) in facade.far.iter().zip(&expected) {
                assert_eq!(a.finish, b.finish);
                assert_eq!(a.mesh.indices(), b.mesh.indices());
                assert_eq!(
                    a.mesh.create_packed_vertex_buffer_data(),
                    b.mesh.create_packed_vertex_buffer_data()
                );
            }
            far[0] += vertices(&facade.far);
            far[1] += facade.far.len();
            assert_eq!(finishes(&facade.near), finishes(&batch(plain())));
        }
        println!(
            "Cottage, Forge [houses, near vertices before/after, near batches, far vertices, far batches]: {totals:?}"
        );
        assert_eq!(far, BASE_FAR);
    }

    #[test]
    fn facade_signs_share_a_closed_clear_lozenge() {
        for (house, window_x) in spacings() {
            let front = house.size_mm[2] as f32 / 2000.;
            let parts = pieces(house);
            let trim: Vec<_> = parts
                .iter()
                .filter(|part| part.name == "shopfront trim" && part.min_y_m > 2.)
                .collect();
            assert_eq!(trim.len(), 10);
            let half = (window_x - PORCH_HOOD_HALF_WIDTH_M - 0.03).min(0.791);
            for part in &trim {
                assert!(volume(&part.mesh).unwrap() > 0.);
                let [lo, hi] = bounds(part);
                let reach = [lo.x.abs(), hi.x.abs()];
                // Clear of the hood, and inside the board and the old strip.
                assert!(reach[0].min(reach[1]) >= PORCH_HOOD_HALF_WIDTH_M + 0.03);
                assert!(reach[0].max(reach[1]) <= window_x + half - 0.04 + TOLERANCE_M);
                assert!(lo.y >= 2.235 && hi.y <= 2.329);
                assert!(lo.z >= front + 0.095 - TOLERANCE_M);
                assert!(hi.z <= front + 0.125 + TOLERANCE_M);
            }

            let board = parts
                .iter()
                .filter(|part| part.name == "shopfronts" && part.min_y_m > 2.);
            let solids: Vec<_> = trim.iter().copied().chain(board).collect();
            for (i, a) in solids.iter().enumerate() {
                for b in &solids[i + 1..] {
                    for s in triangles(&a.mesh) {
                        for t in triangles(&b.mesh) {
                            assert!(!coplanar_overlap(s, t), "coplanar faces at {}", s[0]);
                        }
                    }
                }
            }

            let lozenge = [-1., 1.].map(|side| {
                let solids = sign(house, window_x, side);
                let reach = |solid: &[[Vec3; 3]]| {
                    let points = solid.as_flattened().iter();
                    points.map(|p| p.x.abs()).fold(0., f32::max)
                };
                let central: Vec<_> = solids
                    .iter()
                    .filter(|solid| reach(solid) <= SIGN_LOZENGE_M.x + TOLERANCE_M)
                    .collect();
                let [lozenge] = central[..] else {
                    panic!("one lozenge on each bay")
                };
                // Nothing else crosses the device to catch a second highlight.
                for solid in solids.iter().filter(|&solid| solid != lozenge) {
                    let points = solid.as_flattened();
                    assert!(
                        points.iter().all(|p| p.x > SIGN_LOZENGE_M.x + 0.005)
                            || points.iter().all(|p| p.x < -SIGN_LOZENGE_M.x - 0.005)
                    );
                }
                lozenge.clone()
            });
            assert_eq!(lozenge[0].len(), 12);
            assert_eq!(lozenge[0].len(), lozenge[1].len());
            for (a, b) in lozenge[0]
                .as_flattened()
                .iter()
                .zip(lozenge[1].as_flattened())
            {
                assert!(a.distance(*b) <= TOLERANCE_M, "{a} {b}");
            }
        }
        // The overlap check does find shared area, and ignores a shared edge.
        let t = [Vec3::ZERO, Vec3::X, Vec3::Y];
        assert!(coplanar_overlap(t, t.map(|p| p + Vec3::X * 0.5)));
        assert!(!coplanar_overlap(t, [Vec3::X, Vec3::X + Vec3::Y, Vec3::Y]));
    }

    #[test]
    fn facade_sign_ends_draw_a_wire_fork_and_a_cut_recess() {
        const STEP_M: f32 = 0.001;
        for (house, window_x) in spacings() {
            let half = (window_x - PORCH_HOOD_HALF_WIDTH_M - 0.03).min(0.791);
            let end = half - 0.04;
            let [wire, cut] = [-1., 1.].map(|side| sign(house, window_x, side));
            let column = |solids: &[Vec<[Vec3; 3]>], x: f32| -> Vec<Option<f32>> {
                (-32..=32)
                    .map(|i| front_z(solids, Vec2::new(x, 2.282 + i as f32 * STEP_M + 0.0001)))
                    .collect()
            };
            let covered = |line: &[Option<f32>]| line.iter().filter(|z| z.is_some()).count();

            // Outline at the outer end: two thin prongs against a solid bar.
            let fork = column(&wire, -end + 0.006);
            let bar = column(&cut, end - 0.006);
            assert!((14..=18).contains(&covered(&fork)), "{}", covered(&fork));
            assert!(covered(&bar) >= 64, "{}", covered(&bar));
            assert!(fork[32].is_none() && fork[0].is_some() && fork[64].is_some());

            // Relief across the middle of each repair.
            let front = |solids: &[Vec<[Vec3; 3]>], x: f32, y: f32| {
                front_z(solids, Vec2::new(x, 2.282 + y)).unwrap()
            };
            let mid = end - SIGN_REPAIR_M / 2.;
            let wire_step = front(&wire, -mid, 0.029) - front(&wire, -mid, 0.);
            let cut_step = front(&cut, mid, 0.024) - front(&cut, mid, 0.);
            assert!((wire_step - 0.007).abs() < TOLERANCE_M, "{wire_step}");
            assert!((cut_step - 0.012).abs() < TOLERANCE_M, "{cut_step}");
            // The web is over twice as wide as the wire.
            let proud = |line: Vec<Option<f32>>, z: f32| {
                let near = |p: &&Option<f32>| p.is_some_and(|p| (p - z).abs() < TOLERANCE_M);
                line.iter().filter(near).count()
            };
            let wire_width = proud(column(&wire, -mid), front(&wire, -mid, 0.029));
            let web_width = proud(column(&cut, mid), front(&cut, mid, 0.024));
            assert!(web_width >= 2 * wire_width, "{web_width} {wire_width}");
        }
    }

    #[test]
    fn facade_profiles_keep_the_door_walls_and_shelter() {
        use crate::atmosphere::RoofFootprint;
        const FIXED: [&str; 10] = [
            "wall",
            "plinth",
            "steps",
            "door",
            "door surround",
            "door threshold",
            "porch hood",
            "porch lamp",
            "roof",
            "gable",
        ];
        for house in samples() {
            let shelter = |house: &Building| {
                let roof = RoofFootprint::from_building(house);
                (
                    [roof.center_xz, roof.half_xz],
                    [roof.base_y, roof.eave_y, roof.peak_y, roof.front_wall_z],
                )
            };
            let fixed = |house: &Building| -> Vec<Vec<Vec3>> {
                pieces(house)
                    .iter()
                    .filter(|part| FIXED.contains(&part.name))
                    .map(|part| vectors(&part.mesh, Mesh::ATTRIBUTE_POSITION))
                    .collect()
            };
            let [w, _, d] = house.size_mm.map(|mm| mm as f32 / 1000.);
            let built = dressed(house);
            // The oriel can swap sides, which moves the wall openings.
            let sided = |house: &Building| choose([1., -1., 1.], variant(house.id), 24);
            // The boot scraper's side places a forge's pavement glass in a tread.
            let scraped = |house: &Building| choose([1., -1., 1.], variant(house.id), 48);
            for other in &built {
                assert_eq!(shelter(other), shelter(house));
                let mut twin = house.clone();
                twin.id.slot = (0..64)
                    .find(|&slot| {
                        let mut lot = house.clone();
                        lot.id.slot = slot;
                        Profile::of(variant(lot.id)) != Profile::of(variant(other.id))
                            && sided(&lot) == sided(other)
                            && scraped(&lot) == scraped(other)
                    })
                    .expect("a lot with another profile and the same oriel side");
                assert_eq!(fixed(other), fixed(&twin));

                for part in pieces(other) {
                    let [lo, hi] = bounds(&part);
                    let reach = Vec2::new(w, d) / 2. + Vec2::splat(EAVE_M + TOLERANCE_M);
                    // The vault light lies flush in the lowest step.
                    let flush = part.name.starts_with("vault light");
                    if !flush
                        && !["porch hood", "porch trim", "porch lamp", "steps"].contains(&part.name)
                    {
                        assert!(lo.xz().cmpge(-reach).all(), "{}", part.name);
                        assert!(hi.xz().cmple(reach).all(), "{}", part.name);
                    }
                    // Keep the doorway open from the top step to the hood.
                    let ahead = lo.x < DOOR_OPENING_HALF_M
                        && hi.x > -DOOR_OPENING_HALF_M
                        && hi.z > d / 2. + 0.15;
                    if ahead {
                        let overhead = lo.y >= DOOR_OPENING_TOP_M;
                        assert!(overhead || hi.y <= STEP_TOP_M + 0.01, "{}", part.name);
                    }
                }
            }
        }
    }

    fn triangle_count(parts: &[Part], name: &str) -> usize {
        parts
            .iter()
            .filter(|part| part.name == name)
            .map(|part| part.mesh.count_vertices() / 3)
            .sum()
    }

    #[test]
    fn chimney_mouths_sink_below_their_rims_and_face_outward() {
        let mut checked = 0;
        for house in samples().into_iter().flat_map(dressed) {
            let parts = pieces(&house);
            let named = |name| parts.iter().filter(move |part| part.name == name);
            let pots: Vec<_> = named("chimney pots").collect();
            let mouths: Vec<_> = named("chimney mouths").collect();
            assert_eq!(mouths.len(), pots.len());
            let facade = Facade::build(&house);
            for (pot, mouth) in pots.iter().zip(mouths) {
                let cap = bounds(pot)[1].y;
                let [lo, hi] = bounds(mouth);
                assert!((hi.y - cap - MOUTH_DEPTH_M).abs() < TOLERANCE_M);
                assert!(lo.y < cap, "the collar is seated in the pot");
                assert!(volume(&mouth.mesh).unwrap() > 0.);
                let axis = lo.midpoint(hi).xz();
                for face in triangles(&mouth.mesh) {
                    let [a, b, c] = face;
                    let normal = (b - a).cross(c - a).normalize();
                    let middle = (a + b + c) / 3.;
                    let out = (middle.xz() - axis).normalize();
                    let radial = normal.xz().dot(out);
                    let reach = face.map(|p| (p.xz() - axis).length());
                    // No face closes the mouth above the pot's cap.
                    assert!(reach.iter().all(|r| *r > MOUTH_RADIUS_M - TOLERANCE_M));
                    if reach
                        .iter()
                        .all(|r| (r - MOUTH_RADIUS_M).abs() < TOLERANCE_M)
                    {
                        assert!(radial < -0.8, "the throat faces the axis");
                    } else if reach.iter().all(|r| *r > 0.09) {
                        assert!(radial > 0.8, "the shell faces away");
                    } else {
                        assert!(normal.y.abs() > 0.99);
                        assert_eq!(normal.y > 0., middle.y > cap);
                    }
                }
                checked += 1;
            }
            // Each pot keeps its triangles and gains a 48-triangle collar.
            assert_eq!(triangle_count(&parts, "chimney pots"), pots.len() * 60);
            assert_eq!(triangle_count(&parts, "chimney mouths"), pots.len() * 48);
            assert_eq!(triangle_count(&facade.far, "chimney mouths"), 0);
        }
        assert!(checked >= 9);
    }

    #[test]
    fn gablet_sills_slope_forward_over_a_drip_bead() {
        let mut checked = 0;
        for house in samples() {
            let parts = pieces(house);
            let drips: Vec<_> = parts.iter().filter(|p| p.name == "gablet drip").collect();
            assert_eq!(drips.len(), usize::from(!two_storeys(house)));
            let Some(drip) = drips.first() else {
                continue;
            };
            let [drip_lo, drip_hi] = bounds(drip);
            let sill = parts
                .iter()
                .find(|part| {
                    let [lo, hi] = bounds(part);
                    part.name == "gablet" && (hi.x - lo.x - 0.5).abs() < TOLERANCE_M
                })
                .expect("a sill half a metre wide");
            let [lo, hi] = bounds(sill);
            // The sill keeps the triangles of the box it replaced.
            assert_eq!(sill.mesh.count_vertices(), 36);
            assert_eq!(triangle_count(&parts, "gablet drip"), 12);
            let weather = triangles(&sill.mesh)
                .into_iter()
                .filter_map(|[a, b, c]| {
                    let normal = (b - a).cross(c - a).normalize();
                    (normal.y > 0.5).then_some(normal)
                })
                .collect::<Vec<_>>();
            assert_eq!(weather.len(), 2);
            for normal in weather {
                let slope = normal.z / normal.y;
                assert!((slope - 0.35).abs() < 0.01, "{slope}");
            }
            // The bead hangs under the nose, just behind it, leaving a throat.
            assert!(drip_lo.y < lo.y - 0.015 && drip_hi.y > lo.y);
            assert!(drip_hi.z < hi.z && drip_lo.z > lo.z + 0.05);
            for part in [sill, drip] {
                assert!(volume(&part.mesh).unwrap() > 0.);
                let [lo, hi] = bounds(part);
                let centre = lo.midpoint(hi);
                for [a, b, c] in triangles(&part.mesh) {
                    let normal = (b - a).cross(c - a);
                    assert!(normal.dot((a + b + c) / 3. - centre) > 0.);
                }
            }
            checked += 1;
        }
        assert!(checked >= 1);
    }

    #[test]
    fn shutter_panels_stand_proud_of_their_leaf_in_the_near_mesh_only() {
        assert!(!DISTANT.contains(&"shutter panels"));
        for house in houses() {
            let parts = pieces(house);
            let named = |name| parts.iter().filter(move |part| part.name == name);
            let leaves: Vec<_> = named("shutters").map(bounds).collect();
            let panels: Vec<_> = named("shutter panels").map(bounds).collect();
            assert_eq!(leaves.len(), if two_storeys(house) { 6 } else { 4 });
            assert_eq!(panels.len(), 2 * leaves.len());
            for (pair, [lo, hi]) in panels.as_chunks::<2>().0.iter().zip(&leaves) {
                for [a, b] in pair {
                    assert!(a.x > lo.x + 0.03 && b.x < hi.x - 0.03);
                    assert!(a.y > lo.y + 0.03 && b.y < hi.y - 0.03);
                    // Seated in the leaf and raised more than a centimetre.
                    assert!(a.z < hi.z && b.z > hi.z + 0.01);
                }
                // A rail shows between the two fields.
                assert!(pair[1][0].y - pair[0][1].y > 0.05);
            }
        }
    }

    // Every part's bounds must join a chain of touching bounds down to the ground.
    #[test]
    fn no_facade_part_floats() {
        const SEAT_M: f32 = 0.002;
        for house in samples().into_iter().flat_map(dressed) {
            let parts = pieces(&house);
            let boxes: Vec<_> = parts.iter().map(bounds).collect();
            // Lots are graded level, so y = 0 is the ground.
            let mut held: Vec<bool> = parts
                .iter()
                .zip(&boxes)
                .map(|(part, [lo, _])| {
                    assert!(part.name != "steps" || lo.y < 0., "a step floats");
                    ["plinth", "steps"].contains(&part.name) && lo.y < 0.
                })
                .collect();
            loop {
                let next: Vec<_> = (0..parts.len())
                    .filter(|&i| {
                        let [lo, hi] = boxes[i];
                        !held[i]
                            && boxes.iter().zip(&held).any(|([a, b], &held)| {
                                held && lo.cmple(*b + SEAT_M).all() && hi.cmpge(*a - SEAT_M).all()
                            })
                    })
                    .collect();
                if next.is_empty() {
                    break;
                }
                next.into_iter().for_each(|i| held[i] = true);
            }
            for (part, held) in parts.iter().zip(held) {
                assert!(held, "{} floats", part.name);
            }

            let [w, peak, d] = house.size_mm.map(|mm| mm as f32 / 1000.);
            let rise = [wall_height(&house), peak];
            for (part, [lo, hi]) in parts.iter().zip(&boxes) {
                match part.name {
                    // The foot enters the plinth's lower course.
                    "downpipes" if lo.y < PLINTH_TOP_M => {
                        assert!(lo.y < PLINTH_LEDGE_M);
                        assert!(hi.x.max(-lo.x) <= w / 2. + 0.13);
                        assert!(lo.z > -d / 2. && hi.z < d / 2.);
                    }
                    "chimney" if part.finish != Finish::Stone => {
                        // The slope is lowest at the outer face.
                        let outer = hi.x.max(-lo.x);
                        assert!(lo.y < roof_y(Vec2::new(w, d), rise, outer));
                    }
                    _ => {}
                }
            }
        }
    }

    fn named<'a>(parts: &'a [Part], name: &'a str) -> impl Iterator<Item = &'a Part> {
        parts.iter().filter(move |part| part.name == name)
    }

    fn meet([a, b]: [Vec3; 2], [c, d]: [Vec3; 2]) -> bool {
        a.cmplt(d - TOLERANCE_M).all() && b.cmpgt(c + TOLERANCE_M).all()
    }

    const PLATE_PARTS: [&str; 5] = [
        "kickplate",
        "plate bolt",
        "plate scuff",
        "plate splice",
        "splice rivet",
    ];

    #[test]
    fn forge_kickplate_fits_the_rail_and_localizes_wear_and_repair() {
        for house in samples().into_iter().flat_map(dressed) {
            let parts = pieces(&house);
            let counts = PLATE_PARTS.map(|name| named(&parts, name).count());
            if house.kind != BuildingKind::Forge {
                assert_eq!(counts, [0; 5]);
                continue;
            }
            assert_eq!(counts, [1, 2, 2, 1, 2]);
            let color = |part: &Part| {
                let Some(VertexAttributeValues::Float32x4(colors)) =
                    part.mesh.attribute(Mesh::ATTRIBUTE_COLOR)
                else {
                    panic!("missing plate color")
                };
                colors[0]
            };
            let plate = named(&parts, "kickplate").next().unwrap();
            let [lo, hi] = bounds(plate);
            let face = house.size_mm[2] as f32 / 2000. - DOOR_RECESS_M + 0.074;
            assert!(lo.z < face && hi.z > face && hi.z < face + 0.008);
            assert!(lo.x > -0.475 && hi.x < 0.475 && (hi.x - lo.x - 0.88).abs() < TOLERANCE_M);
            assert!(lo.y > STEP_TOP_M + DOOR_THRESHOLD_PROUD_M && hi.y < STEP_TOP_M + 0.14);
            let patch = named(&parts, "plate splice").next().unwrap();
            assert_ne!(color(patch), color(plate));
            let splice = bounds(patch);
            assert!(splice[0].x > 0.23 && splice[1].x < 0.38);
            for part in parts.iter().filter(|p| PLATE_PARTS[1..].contains(&p.name)) {
                let [a, b] = bounds(part);
                assert_eq!(part.finish, Finish::Iron);
                let [base, top] = if part.name == "splice rivet" {
                    assert_ne!(color(part), color(patch));
                    splice
                } else {
                    [lo, hi]
                };
                assert!(a.xy().cmpgt(base.xy()).all() && b.xy().cmplt(top.xy()).all());
                assert!(a.z < top.z && b.z > top.z && b.z < face + 0.018);
                if part.name == "plate scuff" {
                    assert!(color(part)[0] > color(plate)[0]);
                    assert!(a.x > 0.06 && b.x < 0.20 && b.y - a.y < 0.008);
                }
            }
        }
    }

    #[test]
    fn kickplate_reuses_batches_and_preserves_far_bytes() {
        let mut totals = [[0usize; 2]; 3];
        let mut forges = 0;
        for house in houses() {
            let (mut parts, tread) = assemble(house);
            let facade = Facade::build(house);
            parts.retain(|p| !PLATE_PARTS.contains(&p.name));
            let before = batch(parts.iter());
            let far = batch(distant(&parts, tread.as_ref()));
            let forge = house.kind == BuildingKind::Forge;
            forges += usize::from(forge);
            assert_eq!(
                vertices(&facade.near) - vertices(&before),
                if forge { 144 } else { 0 }
            );
            assert!(
                before
                    .iter()
                    .map(|p| p.finish)
                    .eq(facade.near.iter().map(|p| p.finish))
            );
            assert_eq!(far.len(), facade.far.len());
            for (a, b) in far.iter().zip(&facade.far) {
                assert_eq!(a.finish, b.finish);
                assert_eq!(a.mesh.indices(), b.mesh.indices());
                assert_eq!(
                    a.mesh.create_packed_vertex_buffer_data(),
                    b.mesh.create_packed_vertex_buffer_data()
                );
            }
            for (total, set) in totals.iter_mut().zip([&before, &facade.near, &facade.far]) {
                total[0] += vertices(set);
                total[1] += set.len();
            }
        }
        assert!(forges > 0);
        assert_eq!(totals[2], BASE_FAR);
        println!("{forges} forges, [vertices, batches] near before, near after, far: {totals:?}");
    }

    #[test]
    fn facade_hardware_stays_out_of_the_far_mesh() {
        for name in [
            "shutter pivots",
            "shutter tiebacks",
            "return flap",
            "forge mark",
            "boot scraper",
            "scraper residue",
            "vault light frame",
            "vault light lenses",
        ] {
            assert!(!DISTANT.contains(&name), "{name}");
        }
    }

    #[test]
    fn shutter_tiebacks_latch_over_the_rail_and_swing_clear() {
        const HARDWARE: [&str; 2] = ["shutter pivots", "shutter tiebacks"];
        let [mut fitted, mut skipped] = [0, 0];
        for house in houses() {
            let parts = pieces(house);
            let others: Vec<_> = parts
                .iter()
                .filter(|part| !["wall", "shutters"].contains(&part.name))
                .filter(|part| !HARDWARE.contains(&part.name))
                .collect();
            let tongues: Vec<_> = named(&parts, "shutter tiebacks").collect();
            let pins: Vec<_> = named(&parts, "shutter pivots").map(bounds).collect();
            assert_eq!(tongues.len(), pins.len());
            let front = Transform::from_xyz(0., 0., house.size_mm[2] as f32 / 2000.);
            let openings = front_openings(house);
            let upper = openings.upper.map(|[plain, _]| plain);
            let mut found = 0;
            for opening in openings.ground.into_iter().chain(upper) {
                for side in [-1., 1.] {
                    let at = Vec2::new(
                        opening.x + side * TIEBACK_OFFSET_M,
                        opening.sill - TIEBACK_DROP_M,
                    );
                    let pivot = front * Transform::from_translation(at.extend(0.));
                    let Some(i) = pins
                        .iter()
                        .position(|[lo, hi]| lo.midpoint(*hi).xy().distance(at) < TOLERANCE_M)
                    else {
                        skipped += 1;
                        continue;
                    };
                    found += 1;
                    let leaf = named(&parts, "shutters")
                        .map(bounds)
                        .find(|[lo, hi]| {
                            lo.x < at.x && at.x < hi.x && (lo.y - opening.sill).abs() < TOLERANCE_M
                        })
                        .expect("a leaf over every pivot");
                    // The pin passes under the leaf.
                    assert!(pins[i][1].y <= leaf[0].y - 0.003);
                    for step in 0..=18 {
                        let release = (5. * step as f32).to_radians();
                        let mut brush = Brush::default();
                        tieback_tongue(&mut brush, pivot, side, release);
                        let mesh = brush.finish();
                        assert!(volume(&mesh).unwrap() > 0.);
                        let points = vectors(&mesh, Mesh::ATTRIBUTE_POSITION);
                        let [lo, hi] = points
                            .iter()
                            .fold([Vec3::INFINITY, Vec3::NEG_INFINITY], |[lo, hi], &p| {
                                [lo.min(p), hi.max(p)]
                            });
                        assert!(lo.z - leaf[1].z >= 0.003);
                        let overlap = (hi.y - leaf[0].y).max(0.);
                        if step == 0 {
                            assert!((0.01..=0.025).contains(&overlap), "{overlap}");
                            // Over the bare rail, under the raised field.
                            assert!(lo.x > leaf[0].x && hi.x < leaf[1].x);
                            for panel in named(&parts, "shutter panels").map(bounds) {
                                assert!(!meet([lo, hi], panel));
                            }
                            // The fitted tongue is the latched one.
                            assert_eq!(
                                vectors(&mesh, Mesh::ATTRIBUTE_POSITION),
                                vectors(&tongues[i].mesh, Mesh::ATTRIBUTE_POSITION)
                            );
                        }
                        if step == 18 {
                            assert_eq!(overlap, 0.);
                        }
                        let swept = [lo + TOLERANCE_M, hi - TOLERANCE_M];
                        for other in &others {
                            assert!(!enters(&other.mesh, swept), "{release} {}", other.name);
                        }
                    }
                    let pin = [pins[i][0] + TOLERANCE_M, pins[i][1] - TOLERANCE_M];
                    for other in &others {
                        assert!(!enters(&other.mesh, pin), "pin in {}", other.name);
                    }
                }
            }
            assert_eq!(found, pins.len());
            fitted += found;
        }
        println!("tiebacks fitted {fitted}, skipped {skipped}");
        assert!(fitted > 0 && fitted > 10 * skipped);
    }

    #[test]
    fn a_blocked_shutter_gets_neither_pivot_nor_tongue() {
        let opening = door_opening();
        let mut kit = Kit::default();
        let at = Vec3::new(TIEBACK_OFFSET_M, opening.sill - TIEBACK_DROP_M, 0.1);
        kit.block("window sills", Finish::Stone, 0, at, Vec3::splat(0.02));
        tiebacks(&mut kit, Transform::IDENTITY, opening);
        let names: Vec<_> = kit.0.iter().map(|part| part.name).collect();
        assert_eq!(
            names,
            ["window sills", "shutter pivots", "shutter tiebacks"]
        );
        assert!(bounds(&kit.0[2])[1].x < 0.);
    }

    #[test]
    fn a_tongue_that_would_swing_into_something_below_the_pivot_is_skipped() {
        let opening = door_opening();
        for wall in [
            Transform::IDENTITY,
            Transform::from_rotation(Quat::from_rotation_y(FRAC_PI_2)),
        ] {
            // Wholly between 10 and 18 mm below the right-hand pivot.
            let at = Vec3::new(
                opening.x + TIEBACK_OFFSET_M + 0.02,
                opening.sill - TIEBACK_DROP_M - 0.014,
                TIEBACK_Z_M[0] + 0.004,
            );
            let mut kit = Kit::default();
            let at = wall.transform_point(at);
            kit.block("window sills", Finish::Stone, 0, at, Vec3::splat(0.004));
            tiebacks(&mut kit, wall, opening);
            let names: Vec<_> = kit.0.iter().map(|part| part.name).collect();
            assert_eq!(
                names,
                ["window sills", "shutter pivots", "shutter tiebacks"]
            );
            let [lo, hi] = bounds(&kit.0[2]);
            let along = wall.rotation * Vec3::X;
            assert!(lo.midpoint(hi).dot(along) < opening.x, "the left one fits");
        }
    }

    #[test]
    fn only_forges_carry_one_vault_light_of_eight_lenses_clear_of_the_walk() {
        let [mut forges, mut cottages] = [0, 0];
        let mut sides = [false; 2];
        for house in houses() {
            let (parts, plain) = assemble(house);
            let frames: Vec<_> = named(&parts, "vault light frame").collect();
            let lenses: Vec<_> = named(&parts, "vault light lenses").collect();
            if house.kind != BuildingKind::Forge {
                assert!(frames.is_empty() && lenses.is_empty() && plain.is_none());
                cottages += 1;
                continue;
            }
            forges += 1;
            let ([frame], [glass]) = (&frames[..], &lenses[..]) else {
                panic!("one insert on each forge")
            };
            // Eight separate closed shells of fourteen triangles.
            assert_eq!(glass.mesh.count_vertices(), 8 * 14 * 3);
            assert!(volume(&glass.mesh).unwrap() > 0.);
            assert!(volume(&frame.mesh).unwrap() > 0.);
            let steps: Vec<_> = named(&parts, "steps").map(bounds).collect();
            let [lo, hi] = bounds(frame);
            let front = house.size_mm[2] as f32 / 2000.;
            assert!(lo.x >= 0.6 || hi.x <= -0.6, "clear of the walk");
            assert!(lo.x > steps[2][0].x && hi.x < steps[2][1].x);
            // Ahead of the middle tread, short of the lowest nose.
            assert!(lo.z > steps[1][1].z && hi.z < steps[2][1].z);
            assert!((hi.y - steps[2][1].y).abs() < TOLERANCE_M, "flush");
            let [glass_lo, glass_hi] = bounds(glass);
            assert!(glass_hi.y <= hi.y - 0.004, "recessed");
            assert!(glass_lo.cmpgt(lo).all() && glass_hi.cmplt(hi).all());
            assert!(glass_lo.z > front);
            // The other end from the scraper.
            let scraper = named(&parts, "boot scraper").next().map(bounds).unwrap();
            assert!(scraper[0].x * lo.x < 0.);
            for part in ["boot scraper", "scraper residue"]
                .into_iter()
                .flat_map(|name| named(&parts, name))
            {
                assert!(!meet(bounds(part), [lo, hi]));
            }
            sides[usize::from(lo.x > 0.)] = true;
        }
        assert!(forges > 0 && cottages > 0);
        assert_eq!(sides, [true; 2]);
    }

    #[test]
    fn no_stone_lies_coplanar_with_or_above_the_vault_light() {
        for house in houses().filter(|house| house.kind == BuildingKind::Forge) {
            let parts = pieces(house);
            let tread = named(&parts, "steps").last().unwrap();
            assert!(volume(&tread.mesh).unwrap() > 0.);
            let stone = triangles(&tread.mesh);
            let iron: Vec<_> = ["vault light frame", "vault light lenses"]
                .into_iter()
                .flat_map(|name| named(&parts, name))
                .flat_map(|part| triangles(&part.mesh))
                .collect();
            for &a in &iron {
                assert!(!stone.iter().any(|&b| coplanar_overlap(a, b)), "{a:?}");
            }
            // Down through each lens the first stone is the pocket floor.
            let [lo, hi] = bounds(named(&parts, "vault light frame").next().unwrap());
            let top = bounds(tread)[1].y;
            for lens in lens_centres() {
                let p = lo.midpoint(hi).xz() + lens;
                let under = stone
                    .iter()
                    .filter_map(|&[a, b, c]| {
                        let [u, v] = [b.xz() - a.xz(), c.xz() - a.xz()];
                        let area = u.perp_dot(v);
                        if area.abs() < 1e-9 {
                            return None;
                        }
                        let s = (p - a.xz()).perp_dot(v) / area;
                        let t = u.perp_dot(p - a.xz()) / area;
                        (s >= 0. && t >= 0. && s + t <= 1.)
                            .then_some(a.y + s * (b.y - a.y) + t * (c.y - a.y))
                    })
                    .fold(f32::NEG_INFINITY, f32::max);
                assert!(
                    (under - (top - VAULT_DEPTH_M)).abs() < TOLERANCE_M,
                    "{under}"
                );
            }
        }
    }

    #[test]
    fn vault_lights_leave_the_far_mesh_and_the_batches_alone() {
        for house in houses().filter(|house| house.kind == BuildingKind::Forge) {
            let (parts, plain) = assemble(house);
            let plain = plain.unwrap();
            let lowest = named(&parts, "steps").last().unwrap();
            // The far set's tread is the uncut box over the cut one's extent.
            assert_eq!(plain.mesh.count_vertices(), 36);
            for (a, b) in bounds(&plain).into_iter().zip(bounds(lowest)) {
                assert!(a.distance(b) < TOLERANCE_M, "{a} {b}");
            }
            let steps: Vec<_> = distant(&parts, Some(&plain))
                .filter(|part| part.name == "steps")
                .collect();
            assert_eq!(steps.len(), 3);
            assert_eq!(steps[2].mesh.count_vertices(), 36);
            let without: Vec<_> = Finish::ALL
                .into_iter()
                .filter(|&finish| {
                    parts
                        .iter()
                        .filter(|part| !part.name.starts_with("vault light"))
                        .any(|part| part.finish == finish)
                })
                .collect();
            let near: Vec<_> = Facade::build(house)
                .near
                .iter()
                .map(|part| part.finish)
                .collect();
            assert_eq!(near, without);
        }
    }

    #[test]
    fn small_lenses_fall_back_to_a_patch_that_holds_still() {
        let [stone, iron, glass] = [STONES[0], IRON, LENS_GLASS].map(luminance);
        let radius = LENS_RADIUS_M * (8f32.sqrt() / PI).sqrt();
        let half = LENS_PITCH_M * Vec2::new(1., 2.);
        let scene = |p: Vec2| {
            if lens_centres().iter().any(|c| c.distance(p) <= radius) {
                glass
            } else if p.abs().cmple(half).all() {
                iron
            } else {
                stone
            }
        };
        // The scene over one square pixel, supersampled 8×8.
        let reference = |at: Vec2, pixel: f32| {
            (0..64)
                .map(|i| {
                    let sub = Vec2::new((i % 8) as f32, (i / 8) as f32);
                    scene(at + ((sub + 0.5) / 8. - 0.5) * pixel)
                })
                .sum::<f32>()
                / 64.
        };
        for diameter_px in [1., 2., 4.] {
            let pixel = 2. * radius / diameter_px;
            let reach = (half / pixel).ceil().as_ivec2() + 2;
            let [mut mean, mut truth, mut error, mut discrete] = [0f64; 4];
            for offset in 0..32 {
                let shift = Vec2::new((offset % 8) as f32, (offset / 8) as f32) * pixel / 4.;
                for y in -reach.y..=reach.y {
                    for x in -reach.x..=reach.x {
                        let at = Vec2::new(x as f32, y as f32) * pixel + shift;
                        let reference = reference(at, pixel);
                        let shown = pavement_glass_luminance(at, pixel);
                        mean += f64::from(shown);
                        truth += f64::from(reference);
                        error += f64::from((shown - reference).powi(2));
                        discrete += f64::from((scene(at) - reference).powi(2));
                    }
                }
            }
            let drift = (mean / truth - 1.).abs();
            let ratio = (error / discrete).sqrt();
            println!("{diameter_px} px: mean drift {drift:.5}, rms ratio {ratio:.3}");
            assert!(drift <= 0.03, "{diameter_px} px {drift}");
            if diameter_px == 1. {
                assert!(ratio <= 0.7, "{ratio}");
                // How far each horizontal quarter-pixel step's change strays
                // from the reference's change, filtered and as hard disks.
                let [mut error, mut discrete] = [0f64; 2];
                for row in 0..4 {
                    for y in -reach.y..=reach.y {
                        for x in -reach.x..=reach.x {
                            let frames: [[f32; 3]; 5] = std::array::from_fn(|step| {
                                let shift = Vec2::new(step as f32, row as f32) * pixel / 4.;
                                let at = Vec2::new(x as f32, y as f32) * pixel + shift;
                                [
                                    pavement_glass_luminance(at, pixel),
                                    reference(at, pixel),
                                    scene(at),
                                ]
                            });
                            for pair in frames.windows(2) {
                                let [shown, truth, hard] =
                                    std::array::from_fn(|i| pair[1][i] - pair[0][i]);
                                error += f64::from((shown - truth).powi(2));
                                discrete += f64::from((hard - truth).powi(2));
                            }
                        }
                    }
                }
                let ratio = (error / discrete).sqrt();
                println!("{diameter_px} px: temporal rms ratio {ratio:.4}");
                assert!(ratio <= 0.7, "temporal {ratio}");
            }
        }
    }

    #[test]
    fn four_pixel_lenses_keep_eight_distinct_centres() {
        let radius = LENS_RADIUS_M * (8f32.sqrt() / PI).sqrt();
        let pixel = 2. * radius / 4.;
        let cut = (luminance(IRON) + luminance(LENS_GLASS)) / 2.;
        for offset in 0..32 {
            let shift = Vec2::new((offset % 8) as f32, (offset / 8) as f32) * pixel / 4.;
            // Bright pixels inside the frame, grouped through shared edges.
            let half = LENS_PITCH_M * Vec2::new(1., 2.) - pixel / 2.;
            let mut bright: Vec<IVec2> = (-20..=20)
                .flat_map(|y| (-20..=20).map(move |x| IVec2::new(x, y)))
                .filter(|p| {
                    let at = p.as_vec2() * pixel + shift;
                    at.abs().cmple(half).all() && pavement_glass_luminance(at, pixel) > cut
                })
                .collect();
            let mut centres = 0;
            while let Some(seed) = bright.pop() {
                centres += 1;
                let mut front = vec![seed];
                while let Some(p) = front.pop() {
                    bright.retain(|&q| {
                        let near = (q - p).abs().element_sum() == 1;
                        if near {
                            front.push(q);
                        }
                        !near
                    });
                }
            }
            assert_eq!(centres, 8, "offset {offset}");
        }
    }

    #[test]
    fn only_forges_carry_one_shallow_mark_inside_a_lower_panel() {
        let [mut forges, mut cottages] = [0, 0];
        for house in houses() {
            let parts = pieces(house);
            let marks: Vec<_> = named(&parts, "forge mark").collect();
            if house.kind != BuildingKind::Forge {
                assert!(marks.is_empty());
                cottages += 1;
                continue;
            }
            forges += 1;
            let [mark] = marks[..] else {
                panic!("one mark on each forge")
            };
            assert!(volume(&mark.mesh).unwrap() > 0.);
            let [lo, hi] = bounds(mark);
            let panel = named(&parts, "shopfronts")
                .map(bounds)
                .filter(|[a, b]| b.y - a.y < 0.31 && b.y < 1.)
                .find(|[a, b]| a.x < lo.x && hi.x < b.x)
                .expect("a panel behind the mark");
            let margin = (lo.xy() - panel[0].xy()).min(panel[1].xy() - hi.xy());
            assert!(margin.min_element() >= 0.01, "{margin}");
            let relief = hi.z - panel[1].z;
            assert!(relief > 0. && relief <= 0.008, "{relief}");
            assert!(lo.z < panel[1].z, "seated in the panel");
        }
        assert!(forges > 0 && cottages > 0);
    }

    #[test]
    fn boot_scrapers_stand_on_the_middle_tread_clear_of_the_walk() {
        let fixture = |side| {
            let mut kit = Kit::default();
            boot_scraper(&mut kit, Transform::IDENTITY, side);
            kit.0
        };
        let [left, right] = [-1., 1.].map(fixture);
        assert_eq!(left.len(), right.len());
        for (a, b) in left.iter().zip(&right) {
            let [[a_lo, a_hi], [b_lo, b_hi]] = [a, b].map(bounds);
            assert!(
                (-a_hi.x - b_lo.x).abs() < TOLERANCE_M && (-a_lo.x - b_hi.x).abs() < TOLERANCE_M
            );
            assert!((a_lo.yz() - b_lo.yz()).length() < TOLERANCE_M);
            assert!((a_hi.yz() - b_hi.yz()).length() < TOLERANCE_M);
        }
        let mut drawn = [false; 2];
        for house in houses() {
            let parts = pieces(house);
            let front = house.size_mm[2] as f32 / 2000.;
            let tread = named(&parts, "steps").map(bounds).nth(1).unwrap();
            let above = named(&parts, "steps").map(bounds).next().unwrap();
            let iron: Vec<_> = named(&parts, "boot scraper").map(bounds).collect();
            let [near, far, blade, edge] = iron[..] else {
                panic!("two feet, a blade and its edge")
            };
            for [lo, hi] in [near, far] {
                assert!((lo.y - tread[1].y).abs() < TOLERANCE_M, "grounded");
                assert!(lo.x >= tread[0].x + 0.01 && hi.x <= tread[1].x - 0.01);
                // Ahead of the tread above, short of the middle tread's nose.
                assert!(lo.z >= above[1].z + 0.01 && hi.z <= tread[1].z - 0.01);
            }
            let span = far[0].z - near[1].z;
            assert!((0.09..=0.13).contains(&span), "{span}");
            assert!(blade[0].y > tread[1].y + 0.02, "open under the blade");
            assert!(edge[1].y >= blade[1].y);
            let [residue] = named(&parts, "scraper residue").collect::<Vec<_>>()[..] else {
                panic!("one wedge")
            };
            assert!(volume(&residue.mesh).unwrap() > 0.);
            let [lo, hi] = bounds(residue);
            for [a, b] in iron.iter().copied().chain([[lo, hi]]) {
                assert!(a.x >= 0.6 || b.x <= -0.6, "clear of the walk");
            }
            // Trodden no more than 20 mm past the blade.
            assert!(lo.x >= blade[0].x - 0.02 && hi.x <= blade[1].x + 0.02);
            assert!(lo.z >= blade[0].z - 0.02 && hi.z <= blade[1].z + 0.02);
            // Banked at the inner foot, well below the bright edge.
            assert!(hi.z < near[1].z && hi.y < blade[0].y);
            assert!((lo.y - tread[1].y).abs() < TOLERANCE_M);
            assert!(lo.z > front);
            drawn[usize::from(lo.x > 0.)] = true;
        }
        assert_eq!(drawn, [true; 2]);
    }
}
