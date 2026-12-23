//! Settlement facades. Every part is a closed solid in metres, local to the
//! house base with the street door on +Z, and parts batch by finish.
use crate::garden::{Brush, flower_box};
use bevy::prelude::*;
use elnath_core::{Building, BuildingKind, LotId};
use std::f32::consts::FRAC_PI_2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Finish {
    Stone,
    Plaster,
    Timber,
    Slate,
    Iron,
    Glass,
}

impl Finish {
    pub(crate) const ALL: [Self; 6] = [
        Self::Stone,
        Self::Plaster,
        Self::Timber,
        Self::Slate,
        Self::Iron,
        Self::Glass,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Stone => "facade stone",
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
        let parts = pieces(building);
        Self {
            near: batch(parts.iter()),
            far: batch(parts.iter().filter(|part| DISTANT.contains(&part.name))),
        }
    }
}

// Silhouette and large colour blocks. Everything else is under a few pixels
// beyond the LOD switch.
const DISTANT: [&str; 14] = [
    "wall",
    "plinth",
    "quoins",
    "corner posts",
    "cornice",
    "eave plate",
    "roof",
    "gable",
    "ridge",
    "chimney",
    "steps",
    "porch hood",
    "shutters",
    "window panes",
];

fn batch<'a>(parts: impl Iterator<Item = &'a Part> + Clone) -> Vec<Part> {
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

const WOOD: u32 = 0x653446;
const TRIM: u32 = 0xffcf7d;
const AMBER: u32 = 0xffc35d;
const BRICK: u32 = 0xbf6a4d;
const LEAF: u32 = 0x4d9660;
const SHUTTER: u32 = 0x248987;
const TILE: u32 = 0x247b93;
const SLATE: u32 = 0x414364;
const FASCIA: u32 = 0x784d69;
const GABLE: u32 = 0xffdfba;
const IRON: u32 = 0x3d3750;
const PLASTERS: [u32; 3] = [0xffe0b5, 0xf6dcc4, 0xf3e4c0];
const STONES: [u32; 3] = [0xd9d0cf, 0xcfc8d0, 0xded2c4];

/// The roof reaches this far past the walls. Nothing else may project further.
const EAVE_M: f32 = 0.625;
const STEP_TOP_M: f32 = 0.26;
const PLINTH_LEDGE_M: f32 = 0.14;
const PLINTH_TOP_M: f32 = 0.26;
const WINDOW_SILLS_M: [f32; 2] = [1.46, 3.96];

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

/// Extrudes a counter-clockwise XY outline from `z[0]` to `z[1]`.
/// `tint` picks a colour from the untransformed face normal.
fn extrude(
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
fn fan(points: usize) -> Vec<[usize; 3]> {
    (1..points - 1).map(|i| [0, i, i + 1]).collect()
}

fn cuboid(brush: &mut Brush, pose: Transform, size: Vec3, rgb: u32) {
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
struct Kit(Vec<Part>);

impl Kit {
    fn add(&mut self, name: &'static str, finish: Finish, mesh: Mesh) {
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

    fn block(&mut self, name: &'static str, finish: Finish, rgb: u32, at: Vec3, size: Vec3) {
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

fn is_roof(layer: &str) -> bool {
    matches!(layer, "thatched_gable" | "tile_roof")
}

fn pieces(building: &Building) -> Vec<Part> {
    use Finish::*;
    let [w, peak, d] = building.size_mm.map(|mm| mm as f32 / 1000.);
    let walls = Vec2::new(w, d);
    let seed = variant(building.id);
    let pick = |palette: [u32; 3], shift: u32| palette[(seed >> shift) as usize % palette.len()];
    let stone = pick(STONES, 8);
    let mut kit = Kit::default();

    let mut h = 0.;
    for layer in building.layers.iter().filter(|layer| !is_roof(&layer.mesh)) {
        let top = h + layer.height_mm as f32 / 1000.;
        let (finish, rgb) = if layer.mesh == "smithy" {
            (Stone, BRICK)
        } else {
            (Plaster, pick(PLASTERS, 16))
        };
        kit.band(("wall", finish, rgb), walls, 0., [h, top]);
        if h > 0. {
            kit.band(("belts", Timber, WOOD), walls, 0.04, [h - 0.075, h + 0.075]);
        }
        h = top;
    }
    kit.band(("belts", Timber, WOOD), walls, 0.03, [2.39, 2.55]);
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
    let cornice = h - 0.355;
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

    // Shutters reach 0.791 m from a window's centre. Keep them off the quoins.
    let window_x = (w * 0.31).min(w / 2. - 1.045);
    let reach = (w / 2. - window_x - 0.8).min(0.42);
    kit.add(
        "quoins",
        Stone,
        quoins(walls, reach, [PLINTH_LEDGE_M, cornice], seed),
    );
    roof(&mut kit, walls, [h, peak]);
    door(&mut kit, d, building.kind == BuildingKind::Forge, stone);
    for y in WINDOW_SILLS_M {
        if y + 0.62 <= h {
            windows(&mut kit, walls, window_x, y);
        }
    }
    for sign in [-1., 1.] {
        kit.add(
            "flower box blooms",
            Timber,
            flower_box().translated_by(Vec3::new(sign * window_x, 0.78, d / 2. + 0.24)),
        );
        let mut brace = Brush::default();
        cuboid(
            &mut brace,
            Transform::from_xyz(sign * (w / 2. - 0.45), h - 0.54, d / 2. + 0.038)
                .with_rotation(Quat::from_rotation_z(sign * 0.82)),
            Vec3::new(0.13, 1.04, 0.083),
            WOOD,
        );
        kit.add("braces", Timber, brace.finish());
    }
    if building.kind == BuildingKind::Forge {
        let stack = Vec3::new(w * 0.28, h, -1.);
        for (rgb, lift, size) in [
            (BRICK, 0.74, Vec3::new(0.85, 3.3, 0.85)),
            (stone, 2.4, Vec3::new(1.1, 0.29, 1.1)),
        ] {
            kit.block("chimney", Stone, rgb, stack + Vec3::Y * lift, size);
        }
    }
    kit.0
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
            let tone = (seed >> ((corner * 11 + course * 5) % 61)) as usize % STONES.len();
            cuboid(
                &mut brush,
                Transform::from_xyz(
                    x * centre.x,
                    lo + pitch * (course as f32 + 0.5),
                    z * centre.y,
                ),
                Vec3::new(size.x, pitch - JOINT_M, size.y),
                STONES[tone],
            );
        }
    }
    brush.finish()
}

// A low, swept eave and a folded ridge. The same profile scales to each lot.
fn roof(kit: &mut Kit, walls: Vec2, [h, peak]: [f32; 2]) {
    use Finish::*;
    let height = peak - h;
    let span = walls + Vec2::splat(2. * EAVE_M);
    let half = walls.y / 2.;
    // Unit profile: x spans the eaves and y runs from the eave to the ridge.
    let at = |x: f32, y: f32| Vec2::new(x * span.x, h + y * height);
    const SLAB: f32 = 0.11;
    let upper = [(0.5, 0.), (0.31, 0.24), (0., 1.), (-0.31, 0.24), (-0.5, 0.)];
    let outline: Vec<Vec2> = upper
        .iter()
        .rev()
        .map(|&(x, y)| at(x, y - SLAB))
        .chain(upper.iter().map(|&(x, y)| at(x, y)))
        .collect();
    let caps: Vec<[usize; 3]> = (0..4)
        .flat_map(|k| [[k, k + 1, 8 - k], [k, 8 - k, 9 - k]])
        .collect();
    let mut shell = Brush::default();
    extrude(
        &mut shell,
        &outline,
        &caps,
        [-half - EAVE_M, half + EAVE_M],
        Transform::IDENTITY,
        |normal| if normal.y > 0.15 { SLATE } else { FASCIA },
    );
    kit.add("roof", Slate, shell.finish());

    // The gable wall tucks into the slab and its underside closes the soffit.
    let inset = 0.5 - 0.04 / span.x;
    let mid = SLAB / 2.;
    let outline = [
        (0., -SLAB),
        (inset, -SLAB),
        (inset, -mid),
        (0.31, 0.24 - mid),
        (0., 1. - mid),
        (-0.31, 0.24 - mid),
        (-inset, -mid),
        (-inset, -SLAB),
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
    let under_ridge = peak - SLAB * height;
    for sign in [-1., 1.] {
        kit.block(
            "king post",
            Timber,
            WOOD,
            Vec3::new(0., (h + under_ridge) / 2., sign * (half + 0.53)),
            Vec3::new(0.14, under_ridge - h, 0.1),
        );
    }
}

fn door(kit: &mut Kit, d: f32, forge: bool, stone: u32) {
    use Finish::*;
    let front = d / 2.;
    let mut block = |name, finish, rgb, [x, y, z]: [f32; 3], size: [f32; 3]| {
        kit.block(name, finish, rgb, Vec3::new(x, y, front + z), size.into());
    };
    block("door", Timber, WOOD, [0., 1.1, 0.], [1.32, 2.2, 0.19]);
    block("door", Timber, BRICK, [0., 1.04, 0.1], [1., 2., 0.05]);
    block("knob", Iron, AMBER, [0.35, 1., 0.12], [0.09, 0.09, 0.06]);
    for side in [-0.37, 0.37] {
        for y in [0.57, 1.72] {
            block("hinges", Iron, IRON, [side, y, 0.126], [0.23, 0.073, 0.044]);
        }
    }
    block(
        "porch trim",
        Iron,
        TRIM,
        [0., 2.165, 0.77],
        [1.82, 0.055, 0.05],
    );
    // Hanging lantern: rod, cap, light and base.
    for (finish, rgb, y, size) in [
        (Iron, IRON, 2.02, [0.045, 0.4, 0.045]),
        (Iron, IRON, 1.91, [0.28, 0.07, 0.28]),
        (Glass, AMBER, 1.73, [0.22, 0.31, 0.22]),
        (Iron, IRON, 1.55, [0.26, 0.07, 0.26]),
    ] {
        block("porch lamp", finish, rgb, [0.84, y, 0.54], size);
    }
    // Lots are graded to the base height, so the treads divide a fixed rise.
    for tread in 0..3 {
        let top = STEP_TOP_M * (1. - tread as f32 / 3.);
        block(
            "steps",
            Stone,
            stone,
            [0., top - 0.54, 0.16 + 0.29 * tread as f32],
            [1.55, 1.08, 0.3],
        );
    }

    // Pitched hood, drawn as a depth-height section and swept across the door.
    let section = [(0., 2.14), (0.755, 2.14), (0.755, 2.22), (0., 2.46)].map(Vec2::from);
    let mut hood = Brush::default();
    extrude(
        &mut hood,
        &section,
        &fan(section.len()),
        [-0.9, 0.9],
        Transform::from_xyz(0., 0., front).with_rotation(Quat::from_rotation_y(-FRAC_PI_2)),
        |_| if forge { SLATE } else { TILE },
    );
    kit.add("porch hood", Slate, hood.finish());
}

fn windows(kit: &mut Kit, walls: Vec2, window_x: f32, y: f32) {
    use Finish::*;
    let front = walls.y / 2.;
    for sign in [-1., 1.] {
        let x = sign * window_x;
        let mut block = |name, finish, rgb, [dx, dy, z]: [f32; 3], size: [f32; 3]| {
            let at = Vec3::new(x + dx, y + dy, front + z);
            kit.block(name, finish, rgb, at, size.into());
        };
        for side in [-0.666, 0.666] {
            block(
                "shutters",
                Timber,
                SHUTTER,
                [side, 0., 0.06],
                [0.25, 1.14, 0.08],
            );
        }
        block(
            "flower box leaves",
            Timber,
            LEAF,
            [0., -0.52, 0.18],
            [1.11, 0.14, 0.33],
        );
        block(
            "flower box",
            Timber,
            WOOD,
            [0., -0.64, 0.17],
            [1.24, 0.16, 0.4],
        );
        block(
            "window frames",
            Timber,
            WOOD,
            [0., 0., 0.],
            [1.07, 1.21, 0.15],
        );
        block(
            "window panes",
            Glass,
            AMBER,
            [0., 0., 0.08],
            [0.86, 0.99, 0.04],
        );
        block("mullions", Timber, WOOD, [0., 0., 0.11], [0.07, 1., 0.04]);
        block("mullions", Timber, WOOD, [0., 0., 0.11], [0.87, 0.07, 0.04]);
        // The side elevation has one wide pane per storey.
        for (name, finish, rgb, proud, size) in [
            ("window frames", Timber, WOOD, 0., [0.14, 1.26, 2.2]),
            ("window panes", Glass, AMBER, 0.08, [0.06, 1., 1.94]),
            ("mullions", Timber, WOOD, 0.12, [0.05, 1., 0.1]),
        ] {
            let at = Vec3::new(sign * (walls.x / 2. + proud), y, 0.);
            kit.block(name, finish, rgb, at, size.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::mesh::VertexAttributeValues;
    use elnath_core::{Region, RegionId};
    use std::{collections::HashMap, sync::OnceLock};

    const TOLERANCE_M: f32 = 1e-4;
    const HEAD_ROOM_M: f32 = 2.3;

    fn regions() -> &'static [Region] {
        static REGIONS: OnceLock<Vec<Region>> = OnceLock::new();
        REGIONS.get_or_init(|| {
            // Independent seeds, so generate them on a few threads.
            let regions: Vec<_> = std::thread::scope(|scope| {
                let batches: Vec<_> = (0..4)
                    .map(|batch| {
                        scope.spawn(move || {
                            (batch * 16..batch * 16 + 16)
                                .map(|seed| {
                                    elnath_worldgen::generate(RegionId { seed, x: 0, z: 0 })
                                        .unwrap()
                                        .region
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
            assert_eq!(regions.len(), 64);
            assert!(regions.iter().any(|r| !r.settlement.buildings.is_empty()));
            regions
        })
    }

    fn houses() -> impl Iterator<Item = &'static Building> {
        regions().iter().flat_map(|r| &r.settlement.buildings)
    }

    fn vectors(mesh: &Mesh, attribute: bevy::mesh::MeshVertexAttribute) -> Vec<Vec3> {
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
    fn volume(mesh: &Mesh) -> Result<f32, String> {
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
                match volume(&part.mesh) {
                    Ok(volume) => assert!(volume > 0., "{} is inside out", part.name),
                    // Later kits may use single-sided panes.
                    Err(_) if part.finish == Finish::Glass => {}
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

    #[test]
    fn facade_overhangs_stay_bounded() {
        const PORTED: [&str; 7] = [
            "porch hood",
            "porch trim",
            "porch lamp",
            "steps",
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
}
