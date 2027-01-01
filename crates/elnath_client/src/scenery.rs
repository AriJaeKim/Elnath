use super::{
    Valley,
    atmosphere::{STREET_LUMENS, lamp_sites, lantern},
    facade::{self, Facade, Finish, IRON, Part, STONES, TRIM, cuboid, turned},
    fade::{Pane, crossfade},
    garden::Brush,
    masonry::{COBBLE_TILE_M, Masonry, Stuff, clad},
    paint::Paint,
    room::{self, Glazing},
    street::{self, PropKind},
    water::{DEFAULT_SNOW_SSS, WaterOptics},
};
use bevy::{
    asset::RenderAssetUsages,
    light::{
        CascadeShadowConfig, CascadeShadowConfigBuilder, Cascades, NotShadowCaster,
        cascade::Cascade,
    },
    mesh::{Indices, MeshTag, PrimitiveTopology},
    prelude::*,
};
use bevy_symbios_ground::{HeightMap, HeightMapMeshBuilder};
use elnath_core::{Biome, Region};
use elnath_sim::{TimeOfDay, Weather, WorldClock};
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, TAU};

struct PavingSlab {
    rect: Rect,
    y: f32,
    crowned: bool,
    flat_spans: Vec<[f32; 2]>,
}

// Built alongside the rendered planes on every region change. Keep these
// presentation offsets out of the terrain used by simulation and jumping.
#[derive(Resource, Default)]
pub(crate) struct Paving {
    slabs: Vec<PavingSlab>,
    pool: Vec<(Circle, Vec3)>,
    /// Built by `finalize`. Without it `height` scans every slab.
    grid: Option<PavingGrid>,
}

const PAVING_CELL_M: f32 = 4.;
const PAVING_MAX_GRID_DIM: u32 = 64;
/// Covers float error at the rim of a pool disk, in metres.
const PAVING_DISK_MARGIN_M: f32 = 0.001;

/// Region-local XZ index, laid out like the atmosphere's shelter grid. Each
/// cell owns one contiguous run of slab IDs.
struct PavingGrid {
    /// Around every slab and pool disk. Outside it the terrain is on top.
    bounds: Rect,
    inv_cell: Vec2,
    dims: UVec2,
    offsets: Vec<usize>,
    ids: Vec<usize>,
}

impl PavingGrid {
    fn bake(slabs: &[PavingSlab], pool: &[(Circle, Vec3)]) -> Option<Self> {
        let bounds = slabs
            .iter()
            .map(|slab| slab.rect)
            .chain(pool.iter().map(|(disk, at)| {
                let half = Vec2::splat(disk.radius + PAVING_DISK_MARGIN_M);
                Rect::from_center_half_size(at.xz(), half)
            }))
            .reduce(|all, rect| all.union(rect))?;
        // Widen cells on long axes instead of clipping distant slabs.
        let span = bounds.size();
        let dims = (span / PAVING_CELL_M)
            .ceil()
            .as_uvec2()
            .clamp(UVec2::ONE, UVec2::splat(PAVING_MAX_GRID_DIM));
        let inv_cell = (span / PAVING_MAX_GRID_DIM as f32)
            .max(Vec2::splat(PAVING_CELL_M))
            .recip();
        let mut grid = Self {
            bounds,
            inv_cell,
            dims,
            offsets: Vec::new(),
            ids: Vec::new(),
        };
        let cell_count = (dims.x * dims.y) as usize;
        let mut offsets = vec![0; cell_count + 1];
        for slab in slabs {
            for cell in grid.cells(slab.rect) {
                offsets[cell] += 1;
            }
        }
        // Exclusive ends, filled backwards into starts to keep the input order.
        for i in 1..offsets.len() {
            offsets[i] += offsets[i - 1];
        }
        let mut ids = vec![0; offsets[cell_count]];
        for (id, slab) in slabs.iter().enumerate().rev() {
            for cell in grid.cells(slab.rect) {
                offsets[cell] -= 1;
                ids[offsets[cell]] = id;
            }
        }
        grid.offsets = offsets;
        grid.ids = ids;
        Some(grid)
    }

    fn cell(&self, xz: Vec2) -> UVec2 {
        ((xz - self.bounds.min) * self.inv_cell)
            .as_uvec2()
            .min(self.dims - UVec2::ONE)
    }

    fn cells(&self, rect: Rect) -> impl Iterator<Item = usize> + use<> {
        let (a, b) = (self.cell(rect.min), self.cell(rect.max));
        let width = self.dims.x;
        (a.y..=b.y).flat_map(move |z| (a.x..=b.x).map(move |x| (z * width + x) as usize))
    }

    /// Slabs that may cover `xz`, which lies inside `bounds`.
    fn candidates(&self, xz: Vec2) -> &[usize] {
        let cell = self.cell(xz);
        let i = (cell.y * self.dims.x + cell.x) as usize;
        &self.ids[self.offsets[i]..self.offsets[i + 1]]
    }
}

impl PavingSlab {
    // The surface over `xz`, if this slab covers it.
    fn top(&self, xz: Vec2) -> Option<f32> {
        self.rect.contains(xz).then(|| {
            if self.crowned {
                self.y
                    + street::crown_offset_m(
                        self.rect.size(),
                        xz - self.rect.center(),
                        &self.flat_spans,
                    )
            } else {
                self.y
            }
        })
    }
}

impl Paving {
    /// Index the finished paving. A later slab drops the index again.
    pub(crate) fn finalize(&mut self) {
        self.grid = PavingGrid::bake(&self.slabs, &self.pool);
    }

    pub(crate) fn slab(&mut self, centre: Vec3, size: Vec2) {
        self.grid = None;
        self.slabs.push(PavingSlab {
            rect: Rect::from_center_size(centre.xz(), size),
            y: centre.y,
            crowned: false,
            flat_spans: Vec::new(),
        });
    }

    pub(crate) fn crowned_slab(&mut self, centre: Vec3, size: Vec2, flat_spans: Vec<[f32; 2]>) {
        self.grid = None;
        self.slabs.push(PavingSlab {
            rect: Rect::from_center_size(centre.xz(), size),
            y: centre.y,
            crowned: true,
            flat_spans,
        });
    }

    pub(crate) fn add_curbs(
        &mut self,
        brush: &mut Brush,
        centre: Vec3,
        size: Vec2,
        cut_rects: &[Rect],
        plaza: bool,
    ) {
        for (curb_centre, curb_size) in
            street::append_curb_runs(brush, centre, size, cut_rects, plaza)
        {
            self.slab(curb_centre, curb_size);
        }
    }

    pub(crate) fn height(&self, xz: Vec2, terrain: f32) -> f32 {
        let mut top = terrain;
        match &self.grid {
            Some(grid) if !grid.bounds.contains(xz) => return top,
            Some(grid) => {
                for &id in grid.candidates(xz) {
                    top = self.slabs[id].top(xz).map_or(top, |y| top.max(y));
                }
            }
            None => {
                for slab in &self.slabs {
                    top = slab.top(xz).map_or(top, |y| top.max(y));
                }
            }
        }
        for (disk, at) in &self.pool {
            if at.xz().distance_squared(xz) <= disk.radius * disk.radius {
                top = top.max(at.y);
            }
        }
        top
    }
}

// UVs are metres from the slab centre. Y runs along the street so courses
// cross it, whichever way the street lies.
fn slab(size: Vec2) -> Mesh {
    let mut mesh = Plane3d::default().mesh().size(size.x, size.y).build();
    let turned = size.x > size.y;
    let uvs: Vec<_> = mesh
        .attribute(Mesh::ATTRIBUTE_POSITION)
        .and_then(|values| values.as_float3())
        .map(|positions| {
            positions
                .iter()
                .map(|&[x, _, z]| if turned { [z, x] } else { [x, z] })
                .collect()
        })
        .unwrap_or_default();
    // Tangents run along U. Swapping the axes mirrors the sheet.
    let tangent = if turned {
        [0., 0., 1., -1.]
    } else {
        [1., 0., 0., 1.]
    };
    mesh.insert_attribute(Mesh::ATTRIBUTE_TANGENT, vec![tangent; uvs.len()]);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh
}

/// A rectangle paved in rings around its centre. Each ring takes a whole
/// number of cobble tiles, so its courses close without a seam. The first
/// metres are left open under the pool.
fn rings(size: Vec2) -> Mesh {
    const TURNS: usize = 96;
    const RING_M: f32 = COBBLE_TILE_M / 2.;
    const OPEN_M: f32 = 2. * RING_M;
    let half = size / 2.;
    let corner = half.y.atan2(half.x);
    let mut angles: Vec<f32> = (0..=TURNS)
        .map(|i| i as f32 / TURNS as f32 * TAU)
        .chain([corner, TAU / 2. - corner, TAU / 2. + corner, TAU - corner])
        .collect();
    angles.sort_by(f32::total_cmp);
    angles.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
    let (mut points, mut uvs, mut tangents) = (vec![], vec![], vec![]);
    let mut indices: Vec<u32> = vec![];
    let mut inner = OPEN_M;
    while inner < half.length() {
        let outer = inner + RING_M;
        let tiles = (TAU * (inner + outer) / 2. / COBBLE_TILE_M).round();
        let first = points.len() as u32;
        for angle in &angles {
            let (sin, cos) = angle.sin_cos();
            let edge = (half.x / cos.abs()).min(half.y / sin.abs());
            for radius in [inner.min(edge), outer.min(edge)] {
                points.push([radius * cos, 0., radius * sin]);
                uvs.push([angle / TAU * tiles * COBBLE_TILE_M, radius]);
                tangents.push([-sin, 0., cos, -1.]);
            }
        }
        for i in 0..angles.len() as u32 - 1 {
            let [a, b, c, d] = [0, 1, 2, 3].map(|k| first + 2 * i + k);
            let width = |a: u32, b: u32| uvs[b as usize][1] - uvs[a as usize][1];
            if width(a, b) + width(c, d) > 1e-4 {
                indices.extend([a, c, b, b, c, d]);
            }
        }
        inner = outer;
    }
    let normals = vec![[0., 1., 0.]; points.len()];
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, points)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
    .with_inserted_attribute(Mesh::ATTRIBUTE_TANGENT, tangents)
    .with_inserted_indices(Indices::U32(indices))
}

/// No house starts to drop its small trim nearer the camera than this.
pub(crate) const FACADE_LOD_M: f32 = 30.;
/// Metres over which it goes.
pub(crate) const FACADE_FADE_M: f32 = 4.;

/// One material per finish. Vertex colours carry each tint, so every house
/// and street prop shares them.
struct Finishes {
    stone: Handle<Masonry>,
    brick: Handle<Masonry>,
    plaster: Handle<Masonry>,
    slate: Handle<Masonry>,
    timber: Handle<Masonry>,
    iron: Handle<Masonry>,
    paper: Handle<Pane>,
}

impl Finishes {
    fn wear(&self, entity: &mut EntityCommands, finish: Finish) {
        let material = match finish {
            Finish::Stone => &self.stone,
            Finish::Brick => &self.brick,
            Finish::Plaster => &self.plaster,
            Finish::Slate => &self.slate,
            Finish::Timber => &self.timber,
            Finish::Iron => &self.iron,
            Finish::Glass => {
                entity.insert((MeshMaterial3d(self.paper.clone()), NotShadowCaster));
                return;
            }
        };
        entity.insert(MeshMaterial3d(material.clone()));
        if finish == Finish::Iron {
            // Balusters are thinner than a shadow texel and would shimmer.
            entity.insert(NotShadowCaster);
        }
    }
}

fn piece<M: Material>(
    mesh: &Handle<Mesh>,
    mat: &Handle<M>,
    at: Vec3,
    size: Vec3,
) -> impl Bundle + use<M> {
    (
        crate::RegionVisual,
        Mesh3d(mesh.clone()),
        MeshMaterial3d(mat.clone()),
        Transform::from_translation(at).with_scale(size),
    )
}

/// Linear ground colours in the channel order of [`Region::biome_weights`].
const GROUND_RGB: [Vec3; 4] = [
    Vec3::new(0.27, 0.53, 0.116),
    Vec3::new(0.55, 0.37, 0.16),
    Vec3::new(0.25, 0.28, 0.33),
    Vec3::new(0.82, 0.92, 1.),
];

pub(crate) fn ground_rgb(biome: Biome) -> Vec3 {
    GROUND_RGB[match biome {
        Biome::Grass => 0,
        Biome::Dirt => 1,
        Biome::Rock => 2,
        Biome::Snow => 3,
    }]
}

pub(crate) fn height_map(region: &Region) -> HeightMap {
    let side = usize::from(region.side);
    let mut ground = HeightMap::new(side, side, region.spacing_mm as f32 / 1000.);
    for (dst, mm) in ground.data_mut().iter_mut().zip(&region.heights_mm) {
        *dst = *mm as f32 / 1000.;
    }
    ground
}

/// The whole 2 m grid. The active region and its eight neighbours share it, so
/// their borders meet and a crossing does not change the ground's shape.
pub(crate) fn terrain_mesh(region: &Region) -> Mesh {
    let ground = height_map(region);
    let centre = Vec3::from_array(region.settlement.centre.metres()).xz();
    let mut terrain = HeightMapMeshBuilder::new().build(&ground);
    let colors: Vec<_> = region
        .biome_weights
        .iter()
        .enumerate()
        .map(|(i, pixel)| {
            let biome: Vec3 = pixel
                .iter()
                .zip(GROUND_RGB)
                .map(|(&weight, rgb)| f32::from(weight) / 255. * rgb)
                .sum();
            let side = ground.width();
            let p = Vec2::new((i % side) as f32, (i / side) as f32) * ground.scale() - centre;
            let meadow = (25. - p.abs().max_element()).clamp(0., 5.) / 5.;
            biome
                .lerp(Vec3::new(0.24, 0.48, 0.099), meadow * 0.85)
                .extend(1.)
                .to_array()
        })
        .collect();
    terrain.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    terrain
}

const POOL_SURROUND_M: f32 = 1.9;
const POOL_RIM_M: f32 = 1.82;
const POOL_WATER_M: f32 = 1.76;
/// The floor ends and the surround begins here, hidden under the rim.
const POOL_FLOOR_M: f32 = 1.79;
/// Inner edge of the rim, tucked just under the water.
const POOL_RIM_INNER_M: f32 = 1.74;
const POOL_RIM_LIFT_M: f32 = 0.003;
/// The groove engraved between the two brass copings. The floor shows in it.
const POOL_GROOVE_M: [f32; 2] = [1.773, 1.787];
/// Rise of the outer coping over the inner one.
const POOL_STEP_M: f32 = 0.003;
const POOL_WATER_LIFT_M: f32 = 0.006;

/// Still water in a shallow basin. The defaults suit a lake shore: their foam
/// would cover two fifths of this pool's radius, their swell is too tall, and
/// they are clear enough at 0.8 m to show how close the flat floor is.
fn pool_water() -> WaterOptics {
    WaterOptics::builder()
        .extinction_and_foam(Vec4::new(2.6, 1.7, 1.2, 0.08))
        .ripple_and_rain(Vec4::new(0.012, 5., 1.2, 0.))
        .snow_sss_and_alpha(DEFAULT_SNOW_SSS.extend(0.55))
        .build()
}

/// The dry parts of the pool, facing +Z: the tiled surround, the basin floor
/// and the brass copings. The first two share a plane and never overlap.
fn basin() -> [Mesh; 3] {
    [
        Annulus::new(POOL_FLOOR_M, POOL_SURROUND_M)
            .mesh()
            .resolution(80)
            .build(),
        Circle::new(POOL_FLOOR_M).mesh().resolution(80).build(),
        copings(),
    ]
    .map(|mut mesh| {
        clad(&mut mesh, false);
        mesh
    })
}

/// Two brass rings stepped up from the water, as one indexed mesh facing +Z.
/// Walls reach down to the stone under the rim's lift.
fn copings() -> Mesh {
    const SIDES: u32 = 80;
    let [groove_in, groove_out] = POOL_GROOVE_M;
    let foot = -POOL_RIM_LIFT_M;
    // (radius, height) faces, the first one up. Each normal is to the left of
    // travel, so walls face out of their ring.
    let faces = [
        [(POOL_RIM_INNER_M, 0.), (groove_in, 0.)],
        [(groove_in, 0.), (groove_in, foot)],
        [(groove_out, foot), (groove_out, POOL_STEP_M)],
        [(groove_out, POOL_STEP_M), (POOL_RIM_M, POOL_STEP_M)],
        [(POOL_RIM_M, POOL_STEP_M), (POOL_RIM_M, foot)],
    ];
    let (mut points, mut normals, mut indices) = (vec![], vec![], vec![]);
    for [from, to] in faces {
        let out = Vec2::new(from.1 - to.1, to.0 - from.0).normalize();
        let first = points.len() as u32;
        for i in 0..SIDES {
            let (sin, cos) = (TAU * i as f32 / SIDES as f32).sin_cos();
            for (radius, z) in [from, to] {
                points.push([radius * cos, radius * sin, z]);
                normals.push([out.x * cos, out.x * sin, out.y]);
            }
            let [a, b] = [0, 1].map(|k| first + 2 * i + k);
            let [d, c] = [0, 1].map(|k| first + 2 * ((i + 1) % SIDES) + k);
            indices.extend([a, b, c, a, c, d]);
        }
    }
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, points)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_indices(Indices::U32(indices))
}

pub fn spawn(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    (materials, masonry): (&mut Assets<Paint>, &mut Assets<Masonry>),
    valley: &Valley,
    centre: Vec3,
    region: &Region,
    glazing: impl Into<Glazing>,
) {
    commands.spawn((
        crate::RegionVisual,
        Mesh3d(meshes.add(terrain_mesh(region))),
        MeshMaterial3d(materials.add(Paint::MEADOW)),
    ));

    sky(commands, meshes, materials, centre);

    crate::garden::plant(commands, meshes, materials, valley, region);
    let [setts, lane, tile, floor, brass] = [
        (Stuff::Cobble, 0x8f8b86),
        (Stuff::Cobble, 0x77716c),
        (Stuff::Slate, 0x4c6f75),
        (Stuff::Slate, 0x26343a),
        (Stuff::Iron, 0xb48a4c),
    ]
    .map(|(stuff, rgb)| masonry.add(stuff.tinted(rgb)));

    let mut surfaces = Paving::default();
    let pavings: Vec<(Vec3, Vec2, Rect, bool)> = region
        .settlement
        .roads
        .iter()
        .chain(&region.settlement.plaza)
        .enumerate()
        .map(|(i, paving)| {
            let plaza = i == region.settlement.roads.len();
            let [w, d] = paving.size_xz_mm.map(|mm| mm as f32 / 1000.);
            let at =
                Vec3::from_array(paving.centre.metres()) + Vec3::Y * (0.012 + i as f32 * 0.002);
            let size = Vec2::new(w, d);
            (at, size, Rect::from_center_size(at.xz(), size), plaza)
        })
        .collect();

    let mut curb_brush = Brush::default();
    for (i, &(at, size, _, plaza)) in pavings.iter().enumerate() {
        let inset = size - Vec2::splat(2. * street::CURB_WIDTH_M);
        let others: Vec<Rect> = pavings
            .iter()
            .enumerate()
            .filter_map(|(j, &(_, _, rect, _))| (j != i).then_some(rect))
            .collect();
        let turned = size.x > size.y;
        let flat_spans: Vec<[f32; 2]> = if plaza {
            Vec::new()
        } else {
            others
                .iter()
                .filter_map(|other| {
                    if turned {
                        (other.max.y > at.z - size.y / 2. && other.min.y < at.z + size.y / 2.)
                            .then_some([other.min.x - at.x, other.max.x - at.x])
                    } else {
                        (other.max.x > at.x - size.x / 2. && other.min.x < at.x + size.x / 2.)
                            .then_some([other.min.y - at.z, other.max.y - at.z])
                    }
                })
                .collect()
        };
        surfaces.slab(at, size);
        commands.spawn(piece(&meshes.add(slab(size)), &lane, at, Vec3::ONE));

        let inlay_at = at + Vec3::Y * 0.001;
        let inlay_mesh = if plaza {
            surfaces.slab(inlay_at, inset);
            rings(inset)
        } else {
            let mesh = street::crowned_road(inset, &flat_spans);
            surfaces.crowned_slab(inlay_at, inset, flat_spans);
            mesh
        };
        commands.spawn(piece(&meshes.add(inlay_mesh), &setts, inlay_at, Vec3::ONE));
        surfaces.add_curbs(&mut curb_brush, at, size, &others, plaza);

        if plaza {
            // A shallow tiled pool sits flush with the walkable plaza.
            let pool = at + Vec3::Y * 0.008;
            let parts = [(&tile, 0.), (&floor, 0.), (&brass, POOL_RIM_LIFT_M)];
            for (mesh, (mat, lift)) in basin().into_iter().zip(parts) {
                commands.spawn((
                    crate::RegionVisual,
                    Mesh3d(meshes.add(mesh)),
                    MeshMaterial3d(mat.clone()),
                    Transform::from_translation(pool + Vec3::Y * lift)
                        .with_rotation(Quat::from_rotation_x(-2. * FRAC_PI_4)),
                ));
            }
            // Feet stand on the highest of these.
            for (radius, lift) in [
                (POOL_SURROUND_M, 0.),
                (POOL_RIM_M, POOL_RIM_LIFT_M + POOL_STEP_M),
                (POOL_WATER_M, POOL_WATER_LIFT_M),
            ] {
                surfaces
                    .pool
                    .push((Circle::new(radius), pool + Vec3::Y * lift));
            }
            let water = pool + Vec3::Y * POOL_WATER_LIFT_M;
            // The floor's +Z disc rotates onto +Y. Its clad UVs then match
            // local (x, z) in metres, including the sign of the second axis.
            let mut surface = crate::garden::pool(POOL_WATER_M);
            clad(&mut surface, false);
            commands
                .spawn((
                    crate::RegionVisual,
                    Mesh3d(meshes.add(surface)),
                    Transform::from_translation(water),
                    NotShadowCaster,
                ))
                .queue(crate::water::pour(pool_water()));
        }
    }
    surfaces.finalize();
    commands.insert_resource(surfaces);
    let [stone, brick, plaster, slate, timber, iron] = [
        Stuff::Stone,
        Stuff::Brick,
        Stuff::Plaster,
        Stuff::Slate,
        Stuff::Timber,
        Stuff::Iron,
    ]
    .map(|stuff| masonry.add(stuff.material()));
    let Glazing { paper, room } = glazing.into();
    let finishes = Finishes {
        stone,
        brick,
        plaster,
        slate,
        timber,
        iron,
        paper,
    };
    let mut curb_mesh = curb_brush.finish();
    if curb_mesh.count_vertices() > 0 {
        clad(&mut curb_mesh, false);
        let mut entity = commands.spawn((
            crate::RegionVisual,
            Name::new("street curbs"),
            Mesh3d(meshes.add(curb_mesh)),
            Transform::IDENTITY,
        ));
        finishes.wear(&mut entity, Finish::Stone);
    }
    let mut dress = |origin: Vec3, reach_m: f32, facade: Facade, window: Option<MeshTag>| {
        // Distance is taken from the origin, so allow for the farthest house.
        let start_m = FACADE_LOD_M + reach_m;
        let [near, far] = crossfade(start_m, start_m + FACADE_FADE_M);
        for (parts, range, window) in [(facade.near, near, window), (facade.far, far, None)] {
            for part in parts {
                let mut entity = commands.spawn((
                    crate::RegionVisual,
                    Name::new(part.name),
                    Mesh3d(meshes.add(part.mesh)),
                    Transform::from_translation(origin),
                    range.clone(),
                ));
                // Both LODs use the same veil. Only near glass has an interior.
                if let (Finish::Glass, Some(handle)) = (part.finish, &room) {
                    entity.insert((MeshMaterial3d(handle.clone()), NotShadowCaster));
                    if let Some(tag) = &window {
                        entity.insert(tag.clone());
                    }
                } else {
                    finishes.wear(&mut entity, part.finish);
                }
            }
        }
    };
    for block in facade::blocks(&valley.houses) {
        dress(block.anchor, block.reach_m, block.facade, None);
        for windows in block.windows {
            let tag = room::footprint(windows.size_mm);
            dress(windows.base, 0., windows.glass, tag);
        }
    }
    furnish(commands, meshes, &finishes, valley, centre, region);
}

/// Builds one batched dressed-stone plinth mesh grounding every street lamp and
/// plaza/forge hanging lamp post well below grade so slopes never show gaps.
fn plinth_grounding_mesh(
    street_lamps: &[street::Prop],
    lamp_posts: &[(Transform, f32)],
) -> Option<Mesh> {
    const LAMP_PLINTH: [(f32, f32); 5] = [
        (0., -0.35),
        (0.145, -0.35),
        (0.145, 0.11),
        (0.125, 0.155),
        (0., 0.155),
    ];
    const POST_PLINTH: [(f32, f32); 6] = [
        (0., -0.35),
        (0.19, -0.35),
        (0.19, 0.12),
        (0.155, 0.16),
        (0.145, 0.21),
        (0., 0.21),
    ];
    let mut brush = Brush::default();
    for prop in street_lamps {
        if prop.kind == PropKind::Lamp {
            turned(&mut brush, &LAMP_PLINTH, prop.at, STONES[0], 8);
        }
    }
    for (foot, _) in lamp_posts {
        turned(&mut brush, &POST_PLINTH, foot.translation, STONES[0], 8);
    }
    let mut mesh = brush.finish();
    if mesh.count_vertices() == 0 {
        return None;
    }
    clad(&mut mesh, false);
    Some(mesh)
}

/// Builds one batched Victorian wrought-iron lantern bracket silhouette mesh for
/// all plaza and forge hanging lamp posts, clear of head room and lantern swing.
fn lantern_brackets_mesh(lamp_posts: &[(Transform, f32)]) -> Option<Mesh> {
    const UNDER_SCROLL: [Vec2; 5] = [
        Vec2::new(0.045, 2.66),
        Vec2::new(0.11, 2.75),
        Vec2::new(0.14, 2.89),
        Vec2::new(0.21, 3.01),
        Vec2::new(0.29, 3.12),
    ];
    const UPPER_SCROLL: [Vec2; 5] = [
        Vec2::new(0.02, 3.31),
        Vec2::new(0.14, 3.29),
        Vec2::new(0.29, 3.24),
        Vec2::new(0.45, 3.21),
        Vec2::new(0.56, 3.20),
    ];
    let mut brush = Brush::default();
    for &(foot, _) in lamp_posts {
        let scroll_pose = foot * Transform::from_rotation(Quat::from_rotation_y(-FRAC_PI_2));
        street::iron_scroll(
            &mut brush,
            &UNDER_SCROLL,
            0.013,
            [-0.014, 0.014],
            scroll_pose,
            IRON,
        );
        street::iron_scroll(
            &mut brush,
            &UPPER_SCROLL,
            0.011,
            [-0.012, 0.012],
            scroll_pose,
            IRON,
        );
        cuboid(
            &mut brush,
            foot * Transform::from_xyz(0., 2.615, 0.),
            Vec3::new(0.13, 0.05, 0.13),
            TRIM,
        );
    }
    let mut mesh = brush.finish();
    if mesh.count_vertices() == 0 {
        return None;
    }
    clad(&mut mesh, false);
    Some(mesh)
}

fn furnish(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    finishes: &Finishes,
    valley: &Valley,
    centre: Vec3,
    region: &Region,
) {
    let props = street::dress(valley, region);
    let posts = lamp_sites(valley, centre);
    // A swaying prop moves on its own. Still ones bake into the world.
    let mut still = Vec::new();
    for kind in PropKind::ALL {
        let placed = || props.iter().filter(|prop| prop.kind == kind);
        for part in kind.model() {
            still.extend(
                placed()
                    .filter(|prop| prop.sway().is_none())
                    .map(|prop| Part {
                        mesh: part.mesh.clone().transformed_by(prop.pose()),
                        ..part
                    }),
            );
            let mut shared = None;
            for prop in placed() {
                let Some(sway) = prop.sway() else { continue };
                let mesh = shared.get_or_insert_with(|| meshes.add(part.mesh.clone()));
                let mut entity = commands.spawn((
                    crate::RegionVisual,
                    Name::new(kind.name()),
                    Mesh3d(mesh.clone()),
                    prop.pose(),
                    sway,
                ));
                finishes.wear(&mut entity, part.finish);
            }
        }
    }
    for part in facade::batch(still.iter()) {
        let mut entity = commands.spawn((
            crate::RegionVisual,
            Name::new("still street props"),
            Mesh3d(meshes.add(part.mesh)),
            Transform::IDENTITY,
        ));
        finishes.wear(&mut entity, part.finish);
    }
    if let Some(plinths) = plinth_grounding_mesh(&props, &posts) {
        let mut entity = commands.spawn((
            crate::RegionVisual,
            Name::new("street plinths"),
            Mesh3d(meshes.add(plinths)),
            Transform::IDENTITY,
        ));
        finishes.wear(&mut entity, Finish::Stone);
    }
    if let Some(brackets) = lantern_brackets_mesh(&posts) {
        let mut entity = commands.spawn((
            crate::RegionVisual,
            Name::new("lantern brackets"),
            Mesh3d(meshes.add(brackets)),
            Transform::IDENTITY,
        ));
        finishes.wear(&mut entity, Finish::Iron);
    }
    for at in street::lights(&props) {
        commands.spawn((
            crate::RegionVisual,
            lantern(STREET_LUMENS),
            Transform::from_translation(at),
        ));
    }
}

fn sky(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<Paint>,
    centre: Vec3,
) {
    commands.insert_resource(GlobalAmbientLight {
        color: Color::srgb(0.84, 0.89, 1.),
        brightness: 820.,
        ..default()
    });
    commands.spawn((
        crate::RegionVisual,
        DirectionalLight {
            illuminance: 15500.,
            color: Color::srgb(1., 0.92, 0.82),
            shadow_maps_enabled: true,
            // `touching` in gleam.wgsl traces them without per-frame noise.
            contact_shadows_enabled: false,
            ..default()
        },
        Transform::from_xyz(-5., 8., 4.).looking_at(Vec3::ZERO, Vec3::Y),
        cascades(),
    ));

    let dome = meshes.add(Sphere::new(SKY_RADIUS_M).mesh().uv(32, 16));
    commands.spawn((
        piece(&dome, &materials.add(Paint::SKY), centre, Vec3::ONE),
        NotShadowCaster,
    ));
}

// Encloses the far corners of the distant terrain, 543 m from a plaza at the
// edge of its region, and stays inside the camera's 1000 m far plane.
pub(crate) const SKY_RADIUS_M: f32 = 640.;

// View-space metres. The first cascade covers the traveler at the default
// boom and the nearby plaza. The last one ends inside the 68 m haze, which
// hides where the shadows stop.
const SHADOW_CASCADES: usize = 3;
pub(crate) const NEAR_SHADOW_M: f32 = 7.;
const FAR_SHADOW_M: f32 = 60.;

fn cascades() -> CascadeShadowConfig {
    CascadeShadowConfigBuilder {
        num_cascades: SHADOW_CASCADES,
        first_cascade_far_bound: NEAR_SHADOW_M,
        maximum_distance: FAR_SHADOW_M,
        ..default()
    }
    .build()
}

/// Bevy ends each shadow map at the frustum corner nearest the sun, and a point
/// past that end reads as lit. A head looks for shade up-sun of itself, which
/// leaves the map in a close-up. This raises the end above every such point.
const SUNWARD_ROOM_M: f32 = 1.;

/// Runs between Bevy's cascade and light frustum updates.
pub(crate) fn raise_cascades(mut suns: Query<&mut Cascades>) {
    for mut sun in &mut suns {
        for cascade in sun.cascades.values_mut().flatten() {
            raise(cascade);
        }
    }
}

/// Moves the near end up-sun and leaves the far end and the texel grid alone.
fn raise(cascade: &mut Cascade) {
    // Clip depth is 0 at the far end and 1 at the near end.
    let per_metre = cascade.clip_from_cascade.z_axis.z;
    let squeeze = 1. / (1. + SUNWARD_ROOM_M * per_metre);
    let up_sun = cascade.world_from_cascade.z_axis;
    cascade.world_from_cascade.w_axis += up_sun * SUNWARD_ROOM_M;
    cascade.clip_from_cascade.z_axis.z = per_metre * squeeze;
    cascade.clip_from_world =
        Mat4::from_scale(Vec3::new(1., 1., squeeze)) * cascade.clip_from_world;
}

/// The hour and the weather as every light on screen shows them. The weather
/// part eases, see [`crate::atmosphere::ease`]. Presentation only.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shade {
    pub time: TimeOfDay,
    /// Share of the sky that is overcast.
    pub cloud: f32,
    /// Rim gains of the shadow side and the sun side.
    pub rim: Vec2,
    /// Strength of the rain streaks. Motes and petals make way for them.
    pub rain: f32,
    /// Rain sheen on paving, from 0 (dry) to 1 (storm).
    pub wet: f32,
    /// How fast the wind carries motes and slants the rain, in m/s.
    pub drift_mps: f32,
}

impl Shade {
    /// Everything the weather sets, `t` of the way to `goal`. The hour is the
    /// goal's at once.
    pub(crate) fn toward(self, goal: Self, t: f32) -> Self {
        Self {
            time: goal.time,
            cloud: self.cloud.lerp(goal.cloud, t),
            rim: self.rim.lerp(goal.rim, t),
            rain: self.rain.lerp(goal.rain, t),
            wet: self.wet.lerp(goal.wet, t),
            drift_mps: self.drift_mps.lerp(goal.drift_mps, t),
        }
    }
}

impl From<WorldClock> for Shade {
    fn from(clock: WorldClock) -> Self {
        // Wet air lifts the sun side more than the shadow side.
        let rim = match clock.weather {
            Weather::Clear => Vec2::new(1., 1.),
            Weather::Breeze => Vec2::new(1., 1.04),
            Weather::Rain => Vec2::new(1.05, 1.22),
            Weather::Storm => Vec2::new(0.92, 1.3),
        };
        let (rain, wet, drift_mps) = match clock.weather {
            Weather::Clear => (0., 0., 0.23),
            Weather::Breeze => (0., 0., 0.95),
            Weather::Rain => (1., 0.7, 1.55),
            Weather::Storm => (1., 1., 3.6),
        };
        Self {
            time: clock.time,
            cloud: cloud(clock.weather),
            rim,
            rain,
            wet,
            drift_mps,
        }
    }
}

fn cloud(weather: Weather) -> f32 {
    match weather {
        Weather::Clear => 0.,
        Weather::Breeze => 0.12,
        Weather::Rain => 0.55,
        Weather::Storm => 0.85,
    }
}

// Oklab overcast scaling factors: darken overcast sky/sun while retaining
// readable Oklab chromaticity and hue angle through rain and storm weather.
const OVERCAST_HAZE_LUMA_SCALE: f32 = 0.74;
const OVERCAST_HAZE_CHROMA_SCALE: f32 = 0.72;
const OVERCAST_SUN_LUMA_SCALE: f32 = 0.84;
const OVERCAST_SUN_CHROMA_SCALE: f32 = 0.72;

// Björn Ottosson's MIT Oklab transform (linear sRGB <-> Oklab).
fn linear_srgb_to_oklab(rgb: Vec3) -> Vec3 {
    let c = rgb.max(Vec3::ZERO);
    let l = 0.412_221_46 * c.x + 0.536_332_55 * c.y + 0.051_445_995 * c.z;
    let m = 0.211_903_5 * c.x + 0.680_699_5 * c.y + 0.107_396_96 * c.z;
    let s = 0.088_302_46 * c.x + 0.281_718_84 * c.y + 0.629_978_7 * c.z;
    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();
    Vec3::new(
        0.210_454_26 * l_ + 0.793_617_8 * m_ - 0.004_072_047 * s_,
        1.977_998_5 * l_ - 2.428_592_2 * m_ + 0.450_593_7 * s_,
        0.025_904_037 * l_ + 0.782_771_77 * m_ - 0.808_675_77 * s_,
    )
}

fn oklab_to_linear_srgb(lab: Vec3) -> Vec3 {
    let l_ = lab.x + 0.396_337_78 * lab.y + 0.215_803_76 * lab.z;
    let m_ = lab.x - 0.105_561_35 * lab.y - 0.063_854_17 * lab.z;
    let s_ = lab.x - 0.089_484_18 * lab.y - 1.291_485_5 * lab.z;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    Vec3::new(
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_93 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    )
    .clamp(Vec3::ZERO, Vec3::ONE)
}

/// Scales lightness and chroma in Oklab space to build an overcast endpoint that
/// preserves the clear hour's hue instead of collapsing through neutral gray.
fn oklab_overcast_target(clear_rgb: Vec3, luma_scale: f32, chroma_scale: f32) -> Vec3 {
    let lab = linear_srgb_to_oklab(clear_rgb);
    oklab_to_linear_srgb(Vec3::new(
        lab.x * luma_scale,
        lab.y * chroma_scale,
        lab.z * chroma_scale,
    ))
}

// Linear RGB. The custom world shader also reads the camera fog colour,
// so the painted sky and terrain share the VRMs' changing light.
pub(crate) fn palette(shade: impl Into<Shade>) -> (Vec3, Vec3, f32) {
    let Shade { time, cloud, .. } = shade.into();
    let cloud = if cloud.is_finite() {
        cloud.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (haze, sun, lux) = match time {
        TimeOfDay::Dawn => (Vec3::new(0.6, 0.5, 0.56), Vec3::new(1., 0.74, 0.58), 11500.),
        TimeOfDay::Morning => (
            Vec3::new(0.55, 0.67, 0.78),
            Vec3::new(1., 0.86, 0.72),
            14000.,
        ),
        TimeOfDay::Midday => (Vec3::new(0.54, 0.79, 1.), Vec3::new(1., 0.9, 0.82), 15500.),
        TimeOfDay::Dusk => (
            Vec3::new(0.46, 0.33, 0.37),
            Vec3::new(1., 0.52, 0.32),
            8400.,
        ),
        TimeOfDay::Night => (
            Vec3::new(0.06, 0.085, 0.15),
            Vec3::new(0.5, 0.62, 1.),
            3200.,
        ),
    };
    let overcast_haze =
        oklab_overcast_target(haze, OVERCAST_HAZE_LUMA_SCALE, OVERCAST_HAZE_CHROMA_SCALE);
    let overcast_sun =
        oklab_overcast_target(sun, OVERCAST_SUN_LUMA_SCALE, OVERCAST_SUN_CHROMA_SCALE);
    (
        haze.lerp(overcast_haze, cloud),
        sun.lerp(overcast_sun, cloud),
        lux * (1. - 0.6 * cloud),
    )
}

/// Fog colour at a clear midday, the reference of [`hour`]. Matches world.wgsl.
pub(crate) const NOON_FOG: Vec3 = Vec3::new(0.54, 0.79, 1.);
/// Share of [`hour`] that lit surfaces take on in the world shaders.
pub(crate) const HOUR_SHARE: f32 = 0.85;

/// Half the chroma of a fog colour, as `slate` in world.wgsl.
pub(crate) fn slate(fog: Vec3) -> Vec3 {
    Vec3::splat(fog.dot(Vec3::new(0.2126, 0.7152, 0.0722))).lerp(fog, 0.5)
}

/// Light of the hour and weather, neutral at a clear midday, as `hour` in
/// world.wgsl. `fog` is the haze from [`palette`].
pub(crate) fn hour(fog: Vec3) -> Vec3 {
    slate(fog) / slate(NOON_FOG)
}

/// What the world shaders multiply a lit colour by.
pub(crate) fn hour_light(fog: Vec3) -> Vec3 {
    Vec3::ONE.lerp(hour(fog), HOUR_SHARE)
}

/// How far shaded surfaces lean to blue slate in the Hybrid style, from 0 to 1.
/// The dusk fog is red and would leave shade almost neutral. The night fog is
/// already blue and needs less. Daylight keeps its painted shade.
pub(crate) fn slate_shadow(time: TimeOfDay) -> f32 {
    const DUSK_SHARE: f32 = 0.65;
    const NIGHT_SHARE: f32 = 0.25;
    match time {
        TimeOfDay::Dusk => DUSK_SHARE,
        TimeOfDay::Night => NIGHT_SHARE,
        TimeOfDay::Dawn | TimeOfDay::Morning | TimeOfDay::Midday => 0.,
    }
}

// Linear HDR colors for the shadow and sun sides of the skinned silhouette.
#[derive(Resource, Default, Clone, Copy, PartialEq)]
pub struct RimLight {
    pub fill: Vec3,
    pub key: Vec3,
}

impl RimLight {
    pub(crate) fn at(shade: impl Into<Shade>) -> Self {
        let Shade { time, rim, .. } = shade.into();
        let (fill, key) = match time {
            TimeOfDay::Dawn => ([0.62, 0.2, 0.36], [2.05, 1.02, 0.34]),
            TimeOfDay::Morning => ([0.2, 0.38, 0.92], [1.72, 1.26, 0.7]),
            TimeOfDay::Midday => ([0.07, 0.32, 0.86], [0.36, 1.52, 2.02]),
            TimeOfDay::Dusk => ([0.2, 0.07, 0.92], [2.02, 0.2, 1.02]),
            TimeOfDay::Night => ([0.08, 0.08, 0.42], [0.46, 0.72, 1.56]),
        };
        Self {
            fill: Vec3::from(fill) * rim.x,
            key: Vec3::from(key) * rim.y,
        }
    }
}

pub fn lighting(
    shade: Res<Shade>,
    (mut light, mut fog): (Single<&mut DirectionalLight>, Single<&mut DistanceFog>),
    mut ambient: ResMut<GlobalAmbientLight>,
    mut rim: ResMut<RimLight>,
) {
    if !shade.is_changed() && !light.is_added() {
        return;
    }
    rim.set_if_neq(RimLight::at(*shade));
    let (haze, sun, lux) = palette(*shade);
    fog.color = Color::linear_rgb(haze.x, haze.y, haze.z);
    light.color = Color::linear_rgb(sun.x, sun.y, sun.z);
    light.illuminance = lux;
    ambient.color = fog.color;
    ambient.brightness = 820.;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_facade_lods_share_room_mist_but_only_near_glass_has_a_tag() {
        use room::RoomMaterial;
        let region = &elnath_worldgen::generate(crate::REGION).unwrap().region;
        let valley = Valley::new(region);
        assert!(!valley.houses.is_empty());
        let mut paper_assets = Assets::<Pane>::default();
        let paper = paper_assets.add(crate::fade::pane(default()));
        let mut rooms = Assets::<RoomMaterial>::default();
        let shared = rooms.add(room::window(&paper_assets.get(&paper).unwrap().base));
        let mut counts = Vec::new();
        for room in [None, Some(shared.clone())] {
            let mut world = World::new();
            let mut meshes = Assets::default();
            spawn(
                &mut world.commands(),
                &mut meshes,
                (&mut Assets::default(), &mut Assets::default()),
                &valley,
                Vec3::from_array(region.settlement.centre.metres()),
                region,
                Glazing {
                    paper: paper.clone(),
                    room: room.clone(),
                },
            );
            world.flush();
            let mut glass = 0;
            let mut mapped = 0;
            let mut triangles = 0;
            for entity in world.query::<EntityRef>().iter(&world) {
                let Some(mesh) = entity.get::<Mesh3d>() else {
                    continue;
                };
                let mesh = meshes.get(&mesh.0).unwrap();
                triangles += mesh
                    .indices()
                    .map_or_else(|| mesh.count_vertices(), |indices| indices.len())
                    / 3;
                let window = entity.get::<MeshMaterial3d<RoomMaterial>>();
                if entity
                    .get::<Name>()
                    .is_none_or(|name| name.as_str() != "facade glass")
                {
                    assert!(window.is_none());
                    continue;
                }
                glass += 1;
                assert!(entity.contains::<NotShadowCaster>());
                let plain = entity.get::<MeshMaterial3d<Pane>>();
                if room.is_some() {
                    assert_eq!(window.unwrap().0, shared);
                    assert!(plain.is_none());
                    if !mesh.contains_attribute(Mesh::ATTRIBUTE_UV_1) {
                        assert!(!entity.contains::<MeshTag>());
                        continue;
                    }
                    mapped += 1;
                    let at = entity.get::<Transform>().unwrap().translation;
                    let house = valley
                        .houses
                        .iter()
                        .find(|house| Vec3::from_array(house.base.metres()) == at)
                        .unwrap();
                    let [w, _, d] = house.size_mm;
                    assert_eq!(entity.get::<MeshTag>().unwrap().value, w | (d << 16));
                } else {
                    assert_eq!(plain.unwrap().0, paper);
                    assert!(window.is_none() && !entity.contains::<MeshTag>());
                }
            }
            assert_eq!(glass, 2 * valley.houses.len());
            assert_eq!(
                mapped,
                if room.is_some() {
                    valley.houses.len()
                } else {
                    0
                }
            );
            counts.push((world.entities().len(), triangles));
        }
        assert_eq!(counts[0], counts[1]);
    }

    #[test]
    fn three_cascades_end_inside_the_haze() {
        let config = cascades();
        assert_eq!(config.bounds.len(), 3);
        assert!((config.bounds[0] - 7.).abs() < 1e-3);
        assert!((config.bounds[2] - 60.).abs() < 1e-3);
        assert!(config.bounds.is_sorted());
    }

    #[test]
    fn raised_cascade_holds_points_up_sun_of_its_old_end() {
        // A 14 m wide, 10 m deep map whose near end sits at `centre`.
        let centre = Vec3::new(3., 20., -7.);
        let turn = Quat::from_rotation_arc(Vec3::Z, Vec3::new(1., 8., 4.).normalize());
        let world_from_cascade = Mat4::from_rotation_translation(turn, centre);
        let clip_from_cascade = Mat4::from_cols(
            Vec4::X / 7.,
            Vec4::Y / 7.,
            Vec4::Z / 10.,
            Vec4::new(0., 0., 1., 1.),
        );
        let old = Cascade {
            world_from_cascade,
            clip_from_cascade,
            clip_from_world: clip_from_cascade * world_from_cascade.inverse(),
            texel_size: 14. / 2048.,
        };
        let mut new = old.clone();
        raise(&mut new);
        let at = |cascade: &Cascade, side: f32, up_sun: f32| {
            let point = centre + turn * Vec3::new(side, -side, up_sun);
            cascade.clip_from_world.project_point3(point)
        };
        assert!(at(&old, 2., 0.4).z > 1.);
        assert!(at(&new, 2., 0.4).z < 1.);
        for (up_sun, depth) in [(SUNWARD_ROOM_M, 1.), (-10., 0.)] {
            assert!((at(&new, 2., up_sun).z - depth).abs() < 1e-5);
        }
        assert!(at(&new, 2., -3.).xy().distance(at(&old, 2., -3.).xy()) < 1e-5);
        let rebuilt = new.clip_from_cascade * new.world_from_cascade.inverse();
        assert!(rebuilt.abs_diff_eq(new.clip_from_world, 1e-4));
        assert_eq!(new.texel_size, old.texel_size);
    }

    #[test]
    fn sunward_room_covers_the_head_samples() {
        let shader = include_str!("silk.wesl");
        let metres = |name: &str| -> f32 {
            let line = shader
                .lines()
                .find_map(|line| line.strip_prefix(&format!("const {name}: f32 = ")));
            line.unwrap().trim_end_matches(';').parse().unwrap()
        };
        assert!(metres("HEAD_CLEARANCE_M") + metres("HEAD_SPREAD_M") < SUNWARD_ROOM_M);
    }

    #[test]
    fn top_surface_includes_inset_border_overlap_and_pool() {
        let mut paving = Paving::default();
        paving.slab(Vec3::Y * 0.019, Vec2::splat(7.68));
        paving.slab(Vec3::Y * 0.018, Vec2::splat(8.));
        paving.slab(Vec3::Y * 0.012, Vec2::new(10., 2.));
        paving.pool.push((Circle::new(1.9), Vec3::Y * 0.026));
        let at = |x| paving.height(Vec2::new(x, 0.), 0.);
        assert_eq!(at(0.), 0.026);
        assert_eq!(at(2.7), 0.019);
        assert_eq!(at(3.92), 0.018);
        assert_eq!(at(4.5), 0.012);
        assert_eq!(at(5.1), 0.);
        assert_eq!(paving.height(Vec2::ZERO, 0.1), 0.1);
    }

    #[test]
    fn pool_water_hides_most_of_its_floor() {
        use crate::{masonry::tests::floats, water::WaterSurfaceSample};
        let mesh = crate::garden::pool(POOL_WATER_M);
        let deepest = floats::<4>(&mesh, Mesh::ATTRIBUTE_COLOR)
            .iter()
            .fold(0_f32, |deep, color| deep.max(color[0]));
        assert_eq!(deepest, 0.83);
        let alpha = |depth_m| {
            // Straight down is where water reflects least and shows most.
            let sample = WaterSurfaceSample {
                world_xz: Vec2::ZERO,
                depth_m,
                time_s: 0.,
                view_dir: Vec3::Y,
                sun_dir: Vec3::Y,
                fog: NOON_FOG,
                distance_m: 3.,
            };
            pool_water().evaluate_surface(sample).color.w
        };
        assert!(alpha(deepest) > 0.75, "{}", alpha(deepest));
        for step in 0..=20 {
            let depth_m = deepest * step as f32 / 20.;
            assert!(alpha(depth_m) >= 0.55, "{depth_m} m");
        }
        // The defaults, a lake's, let four fifths of the floor through.
        assert!(
            pool_water().extinction_and_foam().x > WaterOptics::default().extinction_and_foam().x
        );
    }

    #[test]
    fn pool_has_a_dark_slate_floor_and_brass_only_at_the_rim() {
        use crate::masonry::{Masonry, tests::floats};
        let mut app = crate::live::tests::client();
        let world = app.world_mut();
        let pool = world.resource::<Paving>().pool.clone();
        let [(surround, low), (rim, rim_at), (water, top)] = pool[..] else {
            panic!("one pool of three discs")
        };
        assert!(water.radius < rim.radius && rim.radius < surround.radius);
        let mut parts = world.query::<(&Transform, &Mesh3d, &MeshMaterial3d<Masonry>)>();
        let meshes = world.resource::<Assets<Mesh>>();
        let materials = world.resource::<Assets<Masonry>>();
        // Radii in metres, height, material and area of the pool's flat parts.
        let mut parts: Vec<_> = parts
            .iter(world)
            .filter(|(at, ..)| {
                at.translation.xz() == low.xz() && (low.y..=top.y).contains(&at.translation.y)
            })
            .filter_map(|(at, mesh, material)| {
                let mesh = meshes.get(&mesh.0)?;
                let points = floats::<3>(mesh, Mesh::ATTRIBUTE_POSITION);
                let reach = points.iter().map(|&p| Vec3::from(p).length());
                let inner = reach.clone().fold(f32::MAX, f32::min);
                let outer = reach.fold(0., f32::max);
                let up = at.rotation * Vec3::from(floats::<3>(mesh, Mesh::ATTRIBUTE_NORMAL)[0]);
                assert!(up.abs_diff_eq(Vec3::Y, 1e-5));
                let base = &materials.get(&material.0)?.base;
                let corners: Vec<_> = mesh.indices()?.iter().map(|i| points[i]).collect();
                let area: f32 = corners
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|t| {
                        let [a, b, c] = t.map(Vec3::from);
                        (b - a).cross(c - a).length() / 2.
                    })
                    .sum();
                Some((inner, outer, at.translation.y, base.clone(), area))
            })
            .collect();
        parts.sort_by(|a, b| a.1.total_cmp(&b.1));
        let [floor, brass, tile] = &parts[..] else {
            panic!("a floor, a rim and a surround, not {}", parts.len())
        };
        // Stone reaches under the whole water, and lies below the brass.
        assert!(floor.4 > std::f32::consts::PI * water.radius * water.radius);
        assert!(floor.1 > water.radius && floor.2 < brass.2);
        assert!(
            floor.3.base_color_texture.is_some() && floor.3.metallic_roughness_texture.is_some()
        );
        let light = |m: &StandardMaterial| m.base_color.to_linear().to_vec3().element_sum();
        assert!(light(&floor.3) < light(&tile.3) * 0.4);
        // The brass spans 8 cm, of which 6 show, its inner edge just submerged.
        assert!(brass.3.base_color_texture.is_none() && brass.3.metallic > 0.5);
        assert!(brass.0 > water.radius - 0.03 && brass.0 < water.radius);
        assert!((brass.1 - rim.radius).abs() < 1e-4);
        // Feet stand on top of the outer coping, not down in it.
        assert!((rim_at.y - (brass.2 + POOL_STEP_M)).abs() < 1e-5);
        // The surround starts where the floor ends, hidden by the brass.
        assert!((tile.0 - floor.1).abs() < 1e-4 && tile.2 == floor.2);
        assert!(tile.0 > brass.0 && tile.0 < brass.1);
        assert!((tile.1 - surround.radius).abs() < 1e-4);
    }

    #[test]
    fn pool_copings_are_two_stepped_rings_clear_of_the_water() {
        use crate::masonry::tests::floats;
        let mesh = copings();
        let points: Vec<_> = floats::<3>(&mesh, Mesh::ATTRIBUTE_POSITION)
            .into_iter()
            .map(Vec3::from)
            .collect();
        let normals = floats::<3>(&mesh, Mesh::ATTRIBUTE_NORMAL);
        let indices: Vec<_> = mesh.indices().unwrap().iter().collect();
        assert_eq!(indices.len(), 5 * 80 * 6);
        let [groove_in, groove_out] = POOL_GROOVE_M;
        let mut tops = vec![];
        for face in indices.as_chunks::<3>().0 {
            let [a, b, c] = face.map(|i| points[i]);
            let normal = Vec3::from(normals[face[0]]);
            assert!(normal.is_normalized());
            // Winding agrees with the shading normal.
            assert!((b - a).cross(c - a).normalize().dot(normal) > 0.99);
            let radius = (a.xy() + b.xy() + c.xy()).length() / 3.;
            // Nothing covers the groove.
            let corners = [a, b, c].map(|p| p.xy().length());
            assert!(
                corners.iter().all(|&r| r < groove_in + 1e-4)
                    || corners.iter().all(|&r| r > groove_out - 1e-4)
            );
            if normal.z > 0.5 {
                tops.push((radius < groove_in, a.z));
            } else {
                // Walls face away from the middle of their own ring.
                let middle = if radius < 1.78 {
                    (POOL_RIM_INNER_M + groove_in) / 2.
                } else {
                    (groove_out + POOL_RIM_M) / 2.
                };
                let centroid = (a + b + c).xy() / 3.;
                assert!(normal.xy().dot(centroid) * (radius - middle) > 0.);
            }
        }
        assert_eq!(tops.len(), 2 * 80 * 2);
        for (inner, z) in tops {
            assert_eq!(z, if inner { 0. } else { POOL_STEP_M });
        }
        // The inner coping is 3 mm under the water. The outer one is past it.
        const { assert!(POOL_WATER_LIFT_M - POOL_RIM_LIFT_M > 0.002) };
        assert!(groove_out > POOL_WATER_M + 0.02);
    }

    #[test]
    fn paving_courses_cross_the_street_in_metres() {
        for (size, end) in [
            (Vec2::new(2.68, 36.), Vec2::new(1.34, 18.)),
            (Vec2::new(36., 2.68), Vec2::new(1.34, 18.)),
            (Vec2::splat(4.48), Vec2::splat(2.24)),
        ] {
            let mesh = slab(size);
            let Some(bevy::mesh::VertexAttributeValues::Float32x2(uvs)) =
                mesh.attribute(Mesh::ATTRIBUTE_UV_0)
            else {
                panic!("slabs carry UVs")
            };
            assert_eq!(uvs.len(), 4);
            assert!(uvs.iter().all(|&uv| Vec2::from(uv).abs() == end));
        }
    }

    #[test]
    fn paving_tangents_match_the_generator() {
        use crate::masonry::tests::assert_reference_tangents;
        for size in [Vec2::new(2.68, 36.), Vec2::new(36., 2.68)] {
            assert_reference_tangents(&slab(size), 1e-3);
        }
        // The generator averages the bent quads of a ring.
        assert_reference_tangents(&rings(Vec2::new(17., 15.)), 0.1);
    }

    #[test]
    fn plaza_rings_fill_the_square_around_the_pool_and_close() {
        use crate::masonry::tests::floats;
        let size = Vec2::new(17., 15.);
        let mesh = rings(size);
        let points: Vec<_> = floats::<3>(&mesh, Mesh::ATTRIBUTE_POSITION)
            .into_iter()
            .map(|p| Vec3::from(p).xz())
            .collect();
        let uvs = floats::<2>(&mesh, Mesh::ATTRIBUTE_UV_0);
        assert!(points.iter().all(|p| p.abs().cmple(size / 2. + 1e-3).all()));
        let indices: Vec<_> = mesh.indices().unwrap().iter().collect();
        let area: f32 = indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| {
                let [a, b, c] = t.map(|i| points[i]);
                // Counter-clockwise from above, where Z points down the page.
                let area = (c - a).perp_dot(b - a) / 2.;
                assert!(area > -1e-4);
                area
            })
            .sum();
        let open = std::f32::consts::PI * COBBLE_TILE_M * COBBLE_TILE_M;
        assert!(
            (area - (size.element_product() - open)).abs() < 0.1,
            "{area}"
        );
        // Each ring ends on a whole tile.
        let ends = uvs
            .into_iter()
            .zip(&points)
            .filter(|(uv, p)| uv[0] > 1. && p.y.abs() < 1e-3 && p.x > 0.);
        for (uv, _) in ends {
            let tiles = uv[0] / COBBLE_TILE_M;
            assert!((tiles - tiles.round()).abs() < 1e-3, "{tiles}");
        }
    }

    #[test]
    fn rim_separates_sun_and_shadow_in_each_qa_preset() {
        let at = |time, weather| {
            RimLight::at(WorldClock {
                time,
                weather,
                ..WorldClock::at(42, 0)
            })
        };
        let dawn = at(TimeOfDay::Dawn, Weather::Breeze);
        let noon = at(TimeOfDay::Midday, Weather::Clear);
        let dusk = at(TimeOfDay::Dusk, Weather::Rain);
        assert!(dawn.key.x > dawn.key.y && dawn.key.y > dawn.key.z);
        assert!(noon.key.z > noon.key.y && noon.key.y > noon.key.x);
        assert!(dusk.key.x > dusk.key.z && dusk.key.z > dusk.key.y);
        assert!(dusk.fill.z > dusk.fill.x && dusk.fill.x > dusk.fill.y);
        assert!(dusk.key.x > at(TimeOfDay::Dusk, Weather::Clear).key.x);
    }

    #[test]
    fn every_phase_has_finite_distinct_rim_colors() {
        for time in [
            TimeOfDay::Dawn,
            TimeOfDay::Morning,
            TimeOfDay::Midday,
            TimeOfDay::Dusk,
            TimeOfDay::Night,
        ] {
            for weather in [
                Weather::Clear,
                Weather::Breeze,
                Weather::Rain,
                Weather::Storm,
            ] {
                let rim = RimLight::at(WorldClock {
                    time,
                    weather,
                    ..WorldClock::at(42, 0)
                });
                assert!(rim.fill.is_finite() && rim.key.is_finite());
                assert_ne!(rim.fill, rim.key);
            }
        }
    }

    #[test]
    fn phase_and_weather_change_sky_and_sunlight() {
        let mut seen = Vec::new();
        for time in [
            TimeOfDay::Dawn,
            TimeOfDay::Morning,
            TimeOfDay::Midday,
            TimeOfDay::Dusk,
            TimeOfDay::Night,
        ] {
            let mut last = f32::INFINITY;
            for weather in [
                Weather::Clear,
                Weather::Breeze,
                Weather::Rain,
                Weather::Storm,
            ] {
                let (sky, sun, lux) = palette(WorldClock {
                    time,
                    weather,
                    ..WorldClock::at(42, 0)
                });
                assert!(sun.is_finite() && lux > 0. && lux < last);
                assert!(!seen.contains(&sky));
                seen.push(sky);
                last = lux;
            }
        }
    }

    #[test]
    fn finalized_paving_matches_the_linear_scan_in_town_and_wilds() {
        let region = &elnath_worldgen::generate(crate::REGION).unwrap().region;
        let valley = Valley::new(region);
        let mut world = World::new();
        spawn(
            &mut world.commands(),
            &mut Assets::default(),
            (&mut Assets::default(), &mut Assets::default()),
            &valley,
            Vec3::from_array(region.settlement.centre.metres()),
            region,
            &Handle::default(),
        );
        world.flush();
        let mut paving = world.remove_resource::<Paving>().unwrap();
        let grid = paving.grid.as_ref().expect("spawn finalizes the paving");
        let bounds = grid.bounds;
        assert!(!bounds.contains(bounds.max + Vec2::splat(1.)));

        // A fine sweep of the town, a coarse one of the wilds and every edge.
        let lattice = |low: Vec2, high: Vec2, step: f32| {
            let n = ((high - low) / step).ceil().as_uvec2();
            (0..=n.y).flat_map(move |z| {
                (0..=n.x).map(move |x| low + Vec2::new(x as f32, z as f32) * step)
            })
        };
        let edges = paving
            .slabs
            .iter()
            .map(|slab| slab.rect)
            .chain([bounds])
            .flat_map(|r| {
                [r.min, r.max, r.center(), Vec2::new(r.min.x, r.max.y)]
                    .into_iter()
                    .flat_map(|p| [p, p + Vec2::splat(1e-4), p - Vec2::splat(1e-4)])
            });
        let rims = paving.pool.iter().flat_map(|(disk, at)| {
            [Vec2::X, Vec2::NEG_X, Vec2::Y, Vec2::NEG_Y].map(|d| at.xz() + d * disk.radius)
        });
        let points: Vec<Vec2> = lattice(bounds.min - 8., bounds.max + 8., 0.23)
            .chain(lattice(bounds.min - 300., bounds.max + 300., 9.7))
            .chain(edges)
            .chain(rims)
            .chain([Vec2::NAN, Vec2::splat(f32::INFINITY)])
            .collect();
        let sample = |paving: &Paving| -> Vec<u32> {
            points
                .iter()
                .flat_map(|&xz| {
                    let terrain = if xz.is_finite() {
                        valley.point(xz).y
                    } else {
                        0.
                    };
                    [terrain, f32::MIN].map(|t| paving.height(xz, t).to_bits())
                })
                .collect()
        };
        let indexed = sample(&paving);
        paving.grid = None;
        assert_eq!(indexed, sample(&paving));
        // The sweep has to meet paving as well as open ground.
        let paved = points
            .iter()
            .filter(|&&xz| paving.height(xz, f32::MIN) > f32::MIN)
            .count();
        assert!(paved > 1000 && paved < points.len() - 1000, "{paved}");
    }

    #[test]
    fn crowned_paving_matches_road_crown_height_and_preserves_flat_slabs() {
        let mut paving = Paving::default();
        paving.slab(Vec3::Y * 0.012, Vec2::new(3., 24.));
        paving.crowned_slab(Vec3::Y * 0.013, Vec2::new(2.68, 23.68), vec![[-1.5, 1.5]]);
        // Mid-block centreline rises by CROWN_CAMBER_M above the carriageway base.
        assert!(
            (paving.height(Vec2::new(0., 6.), 0.) - (0.013 + street::CROWN_CAMBER_M)).abs() < 1e-5
        );
        // Gutter edge and crossing remain flat.
        assert!((paving.height(Vec2::new(1.34, 6.), 0.) - 0.013).abs() < 1e-5);
        assert!((paving.height(Vec2::ZERO, 0.) - 0.013).abs() < 1e-5);
        // Outer curb/lane border falls back to base height.
        assert!((paving.height(Vec2::new(1.45, 6.), 0.) - 0.012).abs() < 1e-5);
    }

    #[test]
    fn curb_spans_register_in_paving_and_raise_feet_to_curb_top() {
        let mut paving = Paving::default();
        let mut brush = Brush::default();
        let road_at = Vec3::Y * 0.012;
        let road_size = Vec2::new(3., 24.);
        let inset = road_size - Vec2::splat(2. * street::CURB_WIDTH_M);
        let road_top = road_at.y + 0.001;
        let crossing = Rect::from_center_size(Vec2::ZERO, Vec2::new(12., 3.));

        paving.slab(road_at, road_size);
        paving.crowned_slab(Vec3::Y * road_top, inset, vec![[-1.5, 1.5]]);
        paving.add_curbs(&mut brush, road_at, road_size, &[crossing], false);

        let curb_top = road_at.y + street::CURB_HEIGHT_M;
        for sample in [Vec2::new(1.42, 6.), Vec2::new(-1.42, -6.)] {
            let h = paving.height(sample, 0.);
            assert!(
                h >= road_top + street::CURB_HEIGHT_M - 0.002,
                "curb height {h} sank below curb top at {sample}"
            );
            assert!((h - curb_top).abs() < 1e-5, "got {h}, expected {curb_top}");
        }
        // Inside the crossing mouth no curb is emitted, so paving stays flush.
        assert!((paving.height(Vec2::new(1.42, 0.), 0.) - road_at.y).abs() < 1e-5);
        // Outside the curb, terrain height is returned untouched.
        assert_eq!(paving.height(Vec2::new(1.65, 6.), 0.), 0.);

        // Plaza curbs raise all four perimeter edges without leaking into the plaza interior.
        let plaza_at = Vec3::new(30., 0.018, 0.);
        let plaza_size = Vec2::splat(10.);
        paving.slab(plaza_at, plaza_size);
        paving.add_curbs(&mut brush, plaza_at, plaza_size, &[], true);
        let plaza_curb_top = plaza_at.y + street::CURB_HEIGHT_M;
        for offset in [
            Vec2::new(4.92, 0.),
            Vec2::new(-4.92, 0.),
            Vec2::new(0., 4.92),
            Vec2::new(0., -4.92),
            Vec2::new(4.92, 4.92),
        ] {
            let h = paving.height(plaza_at.xz() + offset, 0.);
            assert!(
                (h - plaza_curb_top).abs() < 1e-5,
                "plaza curb at {offset}: got {h}, expected {plaza_curb_top}"
            );
        }
        assert!((paving.height(plaza_at.xz(), 0.) - plaza_at.y).abs() < 1e-5);
    }

    #[test]
    fn plinth_grounding_and_lantern_brackets_are_watertight_grounded_and_clear_heads() {
        use crate::facade::tests::{HEAD_ROOM_M, vectors, volume};
        let props = vec![street::Prop {
            kind: PropKind::Lamp,
            at: Vec3::new(4., 1.2, -3.),
            yaw: 0.,
        }];
        let posts = vec![
            (Transform::from_xyz(-3., 1.5, 2.6), STREET_LUMENS),
            (
                Transform::from_xyz(3., 1.5, -2.6).with_rotation(Quat::from_rotation_y(FRAC_PI_2)),
                STREET_LUMENS,
            ),
        ];

        let plinths = plinth_grounding_mesh(&props, &posts).expect("plinths mesh");
        assert!(volume(&plinths).expect("watertight plinths") > 0.);
        let plinth_pts = vectors(&plinths, Mesh::ATTRIBUTE_POSITION);
        let plinth_nrms = vectors(&plinths, Mesh::ATTRIBUTE_NORMAL);
        assert!(plinth_pts.iter().all(|p| p.is_finite()));
        assert!(
            plinth_nrms
                .iter()
                .all(|n| n.is_finite() && n.is_normalized())
        );
        // Grounded at least 0.3 m below the lowest prop base (1.2 m -> <= 0.9 m).
        let min_y = plinth_pts.iter().fold(f32::INFINITY, |lo, p| lo.min(p.y));
        assert!(min_y <= 1.2 - 0.3, "plinth min_y={min_y}");

        let brackets = lantern_brackets_mesh(&posts).expect("brackets mesh");
        assert!(volume(&brackets).expect("watertight brackets") > 0.);
        let bracket_pts = vectors(&brackets, Mesh::ATTRIBUTE_POSITION);
        let bracket_nrms = vectors(&brackets, Mesh::ATTRIBUTE_NORMAL);
        assert!(bracket_pts.iter().all(|p| p.is_finite()));
        assert!(
            bracket_nrms
                .iter()
                .all(|n| n.is_finite() && n.is_normalized())
        );
        // Every bracket vertex clears head room above the post base (1.5 + 2.3 = 3.8 m).
        let bracket_min_y = bracket_pts.iter().fold(f32::INFINITY, |lo, p| lo.min(p.y));
        assert!(
            bracket_min_y >= 1.5 + HEAD_ROOM_M,
            "bracket min_y={bracket_min_y}"
        );
    }

    #[test]
    fn oklab_palette_preserves_chroma_and_hue_through_rain_and_storm() {
        // 1. Oklab round-trip accuracy across interior linear sRGB samples.
        for rgb in [
            Vec3::new(0.6, 0.5, 0.56),
            Vec3::new(0.54, 0.79, 1.0),
            Vec3::new(1.0, 0.52, 0.32),
            Vec3::new(0.06, 0.085, 0.15),
            Vec3::new(0.5, 0.62, 1.0),
        ] {
            let rt = oklab_to_linear_srgb(linear_srgb_to_oklab(rgb));
            assert!(rt.abs_diff_eq(rgb, 1e-4), "{rgb} -> {rt}");
        }

        let chroma_and_hue = |rgb: Vec3| -> (f32, f32) {
            let lab = linear_srgb_to_oklab(rgb);
            (lab.y.hypot(lab.z), lab.z.atan2(lab.y))
        };
        let hue_diff_deg = |a: f32, b: f32| -> f32 {
            let mut d = (a - b).abs().to_degrees();
            if d > 180.0 {
                d = 360.0 - d;
            }
            d
        };

        // 2. Across every hour, Rain retains >= 80% and Storm >= 70% of clear Oklab chroma
        // with near-zero hue drift instead of collapsing dusk/dawn into muddy gray.
        for time in [
            TimeOfDay::Dawn,
            TimeOfDay::Morning,
            TimeOfDay::Midday,
            TimeOfDay::Dusk,
            TimeOfDay::Night,
        ] {
            let at = |weather| {
                palette(WorldClock {
                    time,
                    weather,
                    ..WorldClock::at(42, 0)
                })
            };
            let (clear_haze, clear_sun, clear_lux) = at(Weather::Clear);
            let (rain_haze, rain_sun, rain_lux) = at(Weather::Rain);
            let (storm_haze, storm_sun, storm_lux) = at(Weather::Storm);
            assert!(clear_lux > rain_lux && rain_lux > storm_lux);

            for (label, clear, rain, storm) in [
                ("haze", clear_haze, rain_haze, storm_haze),
                ("sun", clear_sun, rain_sun, storm_sun),
            ] {
                for color in [clear, rain, storm] {
                    assert!(
                        color.is_finite()
                            && color.min_element() >= 0.0
                            && color.max_element() <= 1.0,
                        "{time:?} {label} {color}"
                    );
                }
                let (c0, h0) = chroma_and_hue(clear);
                let (c_rain, h_rain) = chroma_and_hue(rain);
                let (c_storm, h_storm) = chroma_and_hue(storm);
                assert!(
                    c_rain >= 0.80 * c0,
                    "{time:?} {label} rain chroma collapsed: {c_rain} < 0.80 * {c0}"
                );
                assert!(
                    c_storm >= 0.70 * c0,
                    "{time:?} {label} storm chroma collapsed: {c_storm} < 0.70 * {c0}"
                );
                assert!(
                    hue_diff_deg(h0, h_rain) < 3.0,
                    "{time:?} {label} rain hue drifted: {} deg",
                    hue_diff_deg(h0, h_rain)
                );
                assert!(
                    hue_diff_deg(h0, h_storm) < 3.0,
                    "{time:?} {label} storm hue drifted: {} deg",
                    hue_diff_deg(h0, h_storm)
                );
            }
        }

        // 3. Non-finite or out-of-range cloud values stay finite and bounded.
        for bad_cloud in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, 2.5] {
            let mut shade = Shade::from(WorldClock::at(42, 0));
            shade.cloud = bad_cloud;
            let (haze, sun, lux) = palette(shade);
            assert!(
                haze.is_finite()
                    && sun.is_finite()
                    && lux.is_finite()
                    && lux > 0.0
                    && haze.min_element() >= 0.0
                    && haze.max_element() <= 1.0
                    && sun.min_element() >= 0.0
                    && sun.max_element() <= 1.0,
                "bad_cloud={bad_cloud}: haze={haze} sun={sun} lux={lux}"
            );
        }
    }
}
