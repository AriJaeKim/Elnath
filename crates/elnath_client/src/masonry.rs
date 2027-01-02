//! Physically based stone, brick, plaster, slate, timber and metal. Bevy's
//! standard material supplies the maps, sun shadows, contact shadows and
//! ambient occlusion. `masonry.wesl` adds rain, sky and house reflections and
//! lamp light.
use crate::{
    RegionVisual, Valley,
    atmosphere::{self, Air, PaneGlow, RAIN_MASK_SIDE},
    facade, paint,
    scenery::Shade,
    shaders::{self, FADE_PREPASS, MASONRY},
    silk::RenderStyleMode,
};
use bevy::{
    asset::{uuid::Uuid, uuid_handle},
    math::Affine2,
    mesh::MeshVertexBufferLayoutRef,
    pbr::{ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline},
    prelude::*,
    render::render_resource::{
        AsBindGroup, Extent3d, RenderPipelineDescriptor, SpecializedMeshPipelineError,
        TextureDimension, TextureFormat,
    },
    shader::{ShaderDefVal, ShaderRef},
};

use elnath_core::{Building, BuildingKind, RegionId};
use elnath_sim::TimeOfDay;

/// The exposure mask of a region without roofs.
const OPEN_SKY: Handle<Image> = uuid_handle!("5f3a8c2e-91d4-4a6b-8e57-3b2c0d9f6a14");

/// Maximum opaque building wall blockers packed into the `Weathered` uniform.
/// Covers every generated settlement (up to 4x4 = 16 buildings).
pub(crate) const MAX_WALL_BLOCKERS: usize = 16;
/// Front-wall glass rectangles packed per blocker (`facade::front_panes`).
pub(crate) const PANES_PER_WALL: usize = 4;
/// Seam epsilon (m) for distinguishing concentric plaza rings from outer cobble slabs.
#[cfg(test)]
pub(crate) const COBBLE_SEAM_EPS_M: f32 = 0.002;
/// Distance (m) over which entering road aprons ease from concentric plaza rings to straight courses.
#[cfg(test)]
pub(crate) const COBBLE_ROAD_TRANSITION_M: f32 = 2.4;
/// Normal push (m) keeping exterior wall faces from self-shadowing against their own AABB.
#[cfg(test)]
pub(crate) const WALL_SURFACE_BIAS_M: f32 = 0.03;
/// Max perpendicular depth (m) inside a building wall AABB allowed for street-facing window/door recesses.
#[cfg(test)]
pub(crate) const WALL_RECESS_ALLOW_M: f32 = 0.55;
/// Soft penumbra width (m) across solid wall-corner shadow boundaries.
#[cfg(test)]
pub(crate) const WALL_PENUMBRA_M: f32 = 0.08;
/// Footing depth (m) below building `base.y` so ground cobbles never leak under a wall blocker.
pub(crate) const WALL_FOOTING_M: f32 = 0.5;

pub(crate) type Masonry = ExtendedMaterial<StandardMaterial, Weathered>;

/// Rain and distance on top of the standard material. Matches `Weathered` in
/// masonry.wesl.
#[derive(Asset, TypePath, AsBindGroup, Debug, Clone, PartialEq)]
pub(crate) struct Weathered {
    // Kept current by horizon::match_sky.
    #[uniform(100)]
    pub(crate) air: Air,
    /// Rain film, from 0 (dry) to 1 (storm). Kept current by [`soak`].
    #[uniform(100)]
    pub(crate) wet: f32,
    /// How far a soaked surface darkens, from 0 (metal) to 1 (open stone).
    #[uniform(100)]
    porosity: f32,
    /// Share of level ground that can hold standing water.
    #[uniform(100)]
    pooling: f32,
    /// Victorian noir dusk/night shadow-contrast strength, from 0 (day) to 1 (night).
    /// Kept current by [`soak`].
    #[uniform(100)]
    pub(crate) nocturne: f32,
    /// Plaza cobble seam frame: `(center_x, center_z, unused, outer_half_m)`, with `.z` at `0.`.
    /// Zero for non-cobble materials or regions without a plaza. Kept current by [`soak`].
    #[uniform(100)]
    pub(crate) plaza: Vec4,
    /// Active building wall-blocker count in `.x` (`0..=MAX_WALL_BLOCKERS`).
    #[uniform(100)]
    pub(crate) blocker_meta: UVec4,
    /// Building opaque wall footprints `(min_x, min_z, max_x, max_z)` in world metres.
    #[uniform(100)]
    pub(crate) blocker_xz: [Vec4; MAX_WALL_BLOCKERS],
    /// Building opaque wall spans `(min_y, max_y)` in world metres, then the height
    /// where brick gives way to plaster in the wall's reflection. All-plaster houses
    /// put it below their walls. Last comes the height of the roof ridge, for the
    /// roof's reflection. A ridge at or below `max_y` means no roof.
    #[uniform(100)]
    pub(crate) blocker_y: [Vec4; MAX_WALL_BLOCKERS],
    /// Rain falling now, from 0 to 1. A wet film can outlast it; splash rings
    /// cannot. Kept current by [`soak`].
    #[uniform(100)]
    pub(crate) rain: f32,
    /// Emission of the lit window paper in `.rgb`, zero by day and on anything
    /// but setts. Kept current by [`soak`].
    #[uniform(100)]
    pub(crate) pane_glow: Vec4,
    /// Front-wall glass of each blocker's house, `(min_x, min_y, max_x, max_y)` in
    /// world metres on the face at `blocker_xz.w`.
    #[uniform(100)]
    pub(crate) pane_rects: [[Vec4; PANES_PER_WALL]; MAX_WALL_BLOCKERS],
    /// Where roofs keep the region dry, from `atmosphere::bake_rain_mask`.
    /// [`soak`] swaps the handle when the region changes.
    #[texture(101, sample_type = "u_int")]
    pub(crate) rain_mask: Handle<Image>,
}

/// An R16Uint texture of `side` by `side` cover heights.
fn mask_image(side: usize, cover: &[u16]) -> Image {
    Image::new(
        Extent3d {
            width: side as u32,
            height: side as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        cover.iter().flat_map(|cm| cm.to_le_bytes()).collect(),
        TextureFormat::R16Uint,
        // Only rain_exposure samples the mask after extraction.
        bevy::asset::RenderAssetUsages::RENDER_WORLD,
    )
}

/// How strongly the Victorian noir blue-slate shadow contrast engages for `time`.
pub(crate) fn nocturne(time: TimeOfDay) -> f32 {
    match time {
        TimeOfDay::Dusk => 0.65,
        TimeOfDay::Night => 1.0,
        TimeOfDay::Dawn | TimeOfDay::Morning | TimeOfDay::Midday => 0.0,
    }
}

/// [`nocturne`] in the Hybrid style only, like the slate shadow in [`Air::at`].
fn styled_nocturne(time: TimeOfDay, style: RenderStyleMode) -> f32 {
    match style {
        RenderStyleMode::Hybrid => nocturne(time),
        RenderStyleMode::Endfield | RenderStyleMode::Zzz => 0.,
    }
}

impl MaterialExtension for Weathered {
    fn fragment_shader() -> ShaderRef {
        MASONRY.into()
    }

    fn prepass_fragment_shader() -> ShaderRef {
        FADE_PREPASS.into()
    }

    fn specialize(
        _: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _: &MeshVertexBufferLayoutRef,
        _: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        if let Some(fragment) = &mut descriptor.fragment {
            sample_own_normals(&mut fragment.shader_defs);
        }
        Ok(())
    }
}

/// Stops Bevy from reading the normal back out of the prepass texture. The
/// highlight widening takes its derivatives, and beside an edge the texture
/// holds the normal of the next surface, which dulls every edge in the street.
fn sample_own_normals(defs: &mut Vec<ShaderDefVal>) {
    defs.retain(|def| def != &ShaderDefVal::from("LOAD_PREPASS_NORMALS"));
}

/// One tiling sheet set from assets/textures/victorian.
struct Sheet {
    /// Albedo, normal, then packed occlusion, roughness and metallic.
    bytes: [&'static [u8]; 3],
    /// Mean linear albedo, divided out so mesh colours set the brightness.
    mean: Vec3,
}

impl Sheet {
    /// Filtered mip chains, in the order of [`Sheet::bytes`].
    fn images(&self) -> [Image; 3] {
        let [albedo, normal, orm] = self.bytes;
        [
            paint::masonry_albedo(albedo),
            paint::masonry_normal(normal),
            paint::masonry_orm(orm, normal),
        ]
    }
}

macro_rules! sheet {
    ($name:literal, $mean:expr) => {
        Sheet {
            bytes: [
                include_bytes!(concat!(
                    "../../../assets/textures/victorian/",
                    $name,
                    "_albedo.png"
                )),
                include_bytes!(concat!(
                    "../../../assets/textures/victorian/",
                    $name,
                    "_normal.png"
                )),
                include_bytes!(concat!(
                    "../../../assets/textures/victorian/",
                    $name,
                    "_orm.png"
                )),
            ],
            mean: Vec3::from_array($mean),
        }
    };
}

pub(crate) const SLATE_MEAN: [f32; 3] = [0.067, 0.077, 0.095];
static SHEETS: [Sheet; 5] = [
    sheet!("cobble", [0.058, 0.059, 0.064]),
    sheet!("brick", [0.099, 0.068, 0.056]),
    sheet!("plaster", [0.236, 0.234, 0.237]),
    sheet!("slate", SLATE_MEAN),
    sheet!("timber", [0.060, 0.034, 0.022]),
];

/// Handles of one sheet set, in the order of [`Sheet::bytes`].
fn maps(sheet: usize) -> [Handle<Image>; 3] {
    const FIRST: u128 = 0x5d0f_3f0e_7f6b_4a0a_8a43_0f2f_6b1c_0000;
    std::array::from_fn(|i| {
        Handle::Uuid(
            Uuid::from_u128(FIRST + (sheet * 3 + i) as u128),
            std::marker::PhantomData,
        )
    })
}

/// What a surface is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stuff {
    Cobble,
    Brick,
    Plaster,
    /// Dressed trim: the ashlar sheet at a larger scale.
    Stone,
    Slate,
    Timber,
    Iron,
}

/// One repeat of the cobble sheet holds ten courses.
pub(crate) const COBBLE_TILE_M: f32 = 1.6;
/// Width of one granite sett course in metres (`COBBLE_TILE_M / 10`).
#[cfg(test)]
pub(crate) const COBBLE_COURSE_M: f32 = COBBLE_TILE_M / 10.;
pub(crate) const SLATE_TILE_M: f32 = 2.4;
const SLATE_SHEET: usize = 3;

/// The pool refracts the same repeating sRGB image as its opaque floor.
pub(crate) fn slate_albedo() -> Handle<Image> {
    let [albedo, _, _] = maps(SLATE_SHEET);
    albedo
}

impl Stuff {
    /// Index into [`SHEETS`], and the metres that one repeat covers.
    fn sheet(self) -> Option<(usize, f32)> {
        Some(match self {
            Self::Cobble => (0, COBBLE_TILE_M),
            Self::Brick => (1, 1.),
            Self::Plaster => (2, 2.),
            Self::Stone => (2, 2.6),
            // Eight courses per tile match the 0.3 m modelled slates.
            Self::Slate => (SLATE_SHEET, SLATE_TILE_M),
            Self::Timber => (4, 1.),
            Self::Iron => return None,
        })
    }

    fn weathered(self) -> Weathered {
        let (porosity, pooling) = match self {
            Self::Cobble => (1., 1.),
            Self::Brick => (0.9, 0.),
            Self::Plaster => (0.8, 0.),
            Self::Stone => (0.8, 0.5),
            Self::Slate => (0.5, 0.),
            Self::Timber => (0.6, 0.),
            Self::Iron => (0., 0.),
        };
        Weathered {
            air: Air::NEUTRAL,
            wet: 0.,
            porosity,
            pooling,
            nocturne: 0.,
            plaza: Vec4::ZERO,
            blocker_meta: UVec4::ZERO,
            blocker_xz: [Vec4::ZERO; MAX_WALL_BLOCKERS],
            blocker_y: [Vec4::ZERO; MAX_WALL_BLOCKERS],
            rain: 0.,
            pane_glow: Vec4::ZERO,
            pane_rects: [[Vec4::ZERO; PANES_PER_WALL]; MAX_WALL_BLOCKERS],
            rain_mask: OPEN_SKY,
        }
    }

    pub(crate) fn material(self) -> Masonry {
        self.tinted(0xffffff)
    }

    /// `rgb` multiplies the mesh colours, and is the average colour of a mesh
    /// that has none.
    pub(crate) fn tinted(self, rgb: u32) -> Masonry {
        let [_, r, g, b] = rgb.to_be_bytes();
        let tint = Color::srgb_u8(r, g, b).to_linear();
        let base = match self.sheet() {
            None => StandardMaterial {
                base_color: tint.into(),
                metallic: 0.8,
                perceptual_roughness: 0.46,
                ..default()
            },
            Some((sheet, tile_m)) => {
                let [albedo, normal, orm] = maps(sheet);
                let gain = tint.to_vec3() / SHEETS[sheet].mean;
                StandardMaterial {
                    base_color: Color::linear_rgb(gain.x, gain.y, gain.z),
                    base_color_texture: Some(albedo),
                    normal_map_texture: Some(normal),
                    occlusion_texture: Some(orm.clone()),
                    metallic_roughness_texture: Some(orm),
                    // Both multiply the sheet.
                    metallic: 1.,
                    perceptual_roughness: 1.,
                    uv_transform: Affine2::from_scale(Vec2::splat(tile_m.recip())),
                    ..default()
                }
            }
        };
        Masonry {
            base,
            extension: self.weathered(),
        }
    }
}

pub fn register(app: &mut App) {
    shaders::insert(app, &MASONRY);
    let mut images = app.world_mut().resource_mut::<Assets<Image>>();
    images.insert(OPEN_SKY.id(), mask_image(1, &[0])).unwrap();
    for (i, sheet) in SHEETS.iter().enumerate() {
        for (map, image) in maps(i).iter().zip(sheet.images()) {
            images.insert(map.id(), image).unwrap();
        }
    }
    app.add_plugins(MaterialPlugin::<Masonry>::default());
}

/// Fixed-capacity opaque building wall blockers synced into `Weathered`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct WallBlockers {
    pub(crate) count: u32,
    pub(crate) xz: [Vec4; MAX_WALL_BLOCKERS],
    pub(crate) y: [Vec4; MAX_WALL_BLOCKERS],
    pub(crate) panes: [[Vec4; PANES_PER_WALL]; MAX_WALL_BLOCKERS],
}

/// Packs solid vertical wall AABBs from `buildings` into a stack-allocated uniform block.
/// When more than `MAX_WALL_BLOCKERS` buildings exist, keeps the nearest ones to `focus_xz`.
pub(crate) fn pack_wall_blockers(buildings: &[Building], focus_xz: Option<Vec2>) -> WallBlockers {
    let mut out = WallBlockers::default();
    if buildings.is_empty() {
        return out;
    }
    let panes = |building: &Building| {
        let base = Vec3::from_array(building.base.metres());
        let shift = Vec4::new(base.x, base.y, base.x, base.y);
        facade::front_panes(building).map(|pane| {
            let pane = Vec4::from_array(pane);
            if pane == Vec4::ZERO {
                pane
            } else {
                pane + shift
            }
        })
    };
    let to_bounds = |building: &Building| -> Option<(Vec4, Vec4, Vec2)> {
        let [w, peak, d] = building.size_mm.map(|mm| mm as f32 / 1000.);
        if w <= 0. || d <= 0. || peak <= 0. {
            return None;
        }
        let base = Vec3::from_array(building.base.metres());
        let wall_h: f32 = building
            .layers
            .iter()
            .filter(|layer| !matches!(layer.mesh.as_str(), "thatched_gable" | "tile_roof"))
            .map(|layer| layer.height_mm as f32 / 1000.)
            .sum();
        let eave_h = if wall_h > 0. { wall_h.min(peak) } else { peak };
        let xz = Vec4::new(
            base.x - w * 0.5,
            base.z - d * 0.5,
            base.x + w * 0.5,
            base.z + d * 0.5,
        );
        let floor = base.y - WALL_FOOTING_M;
        // Only forges stand in brick, up to the string course.
        let brick_top = if building.kind == BuildingKind::Forge {
            base.y + facade::STRING_M
        } else {
            floor - 1.
        };
        let y = Vec4::new(floor, base.y + eave_h, brick_top, base.y + peak);
        Some((xz, y, base.xz()))
    };

    if buildings.len() <= MAX_WALL_BLOCKERS {
        let mut idx = 0usize;
        for building in buildings {
            if let Some((xz, y, _)) = to_bounds(building) {
                out.xz[idx] = xz;
                out.y[idx] = y;
                out.panes[idx] = panes(building);
                idx += 1;
            }
        }
        out.count = idx as u32;
        return out;
    }

    let centre = focus_xz.unwrap_or_else(|| {
        let sum: Vec2 = buildings
            .iter()
            .map(|b| Vec3::from_array(b.base.metres()).xz())
            .sum();
        sum / buildings.len() as f32
    });
    let mut ranked: Vec<(f32, usize, Vec4, Vec4)> = buildings
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            let (xz, y, pos) = to_bounds(b)?;
            Some((pos.distance_squared(centre), i, xz, y))
        })
        .collect();
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    for (dst, (_, src, xz, y)) in ranked.into_iter().take(MAX_WALL_BLOCKERS).enumerate() {
        out.xz[dst] = xz;
        out.y[dst] = y;
        out.panes[dst] = panes(&buildings[src]);
        out.count = (dst + 1) as u32;
    }
    out
}

#[cfg(test)]
fn cobble_plaza_tiles(outer_h: f32) -> f32 {
    let ref_r = outer_h + COBBLE_COURSE_M;
    (std::f32::consts::TAU * ref_r / COBBLE_TILE_M + 0.5)
        .floor()
        .max(1.)
}

#[cfg(test)]
fn cobble_sector_turn(rel: Vec2) -> f32 {
    let abs_rel = rel.abs();
    if abs_rel.x >= abs_rel.y {
        if rel.x >= 0. {
            return rel.y.atan2(rel.x) / std::f32::consts::TAU;
        }
        return 0.5 + (-rel.y).atan2(-rel.x) / std::f32::consts::TAU;
    }
    if rel.y >= 0. {
        return 0.25 + (-rel.x).atan2(rel.y) / std::f32::consts::TAU;
    }
    0.75 + rel.x.atan2(-rel.y) / std::f32::consts::TAU
}

/// CPU mirror of `unbroken_u` in `masonry.wesl` for one 2x2 pixel quad, in
/// top-left, top-right, bottom-left, bottom-right order.
#[cfg(test)]
fn unbroken_u(u: [f32; 4], period: f32) -> [f32; 4] {
    let shifted = u.map(|u| if u < 0.375 * period { u + period } else { u });
    let fwidth_coarse = |q: [f32; 4]| (q[1] - q[0]).abs() + (q[2] - q[0]).abs();
    if fwidth_coarse(shifted) < fwidth_coarse(u) - 0.5 * period {
        shifted
    } else {
        u
    }
}

#[cfg(test)]
fn align_entering_road(
    rel: Vec2,
    along: f32,
    across: f32,
    quadrant: f32,
    outer_h: f32,
    rect_t: Vec4,
) -> (Vec2, Vec4) {
    let apron_tiles = cobble_plaza_tiles(outer_h);
    let base_u = quadrant * apron_tiles * COBBLE_TILE_M;
    let rect_uv = Vec2::new(base_u + across, along);
    let blend = smoothstep_f32(0., 1., (along - outer_h) / COBBLE_ROAD_TRANSITION_M);
    if blend >= 1. {
        return (rect_uv, rect_t);
    }
    let r = rel.length().max(1e-4);
    let local_turn = across.atan2(along) / std::f32::consts::TAU;
    let polar_uv = Vec2::new((quadrant + local_turn) * apron_tiles * COBBLE_TILE_M, r);
    let polar_t = Vec3::new(-rel.y / r, 0., rel.x / r);
    let blended_t = polar_t.lerp(rect_t.truncate(), blend).normalize();
    (polar_uv.lerp(rect_uv, blend), blended_t.extend(rect_t.w))
}

/// CPU mirror of `align_cobble_uv` in `masonry.wesl`.
#[cfg(test)]
pub(crate) fn align_cobble_uv(
    world_xz: Vec2,
    uv: Vec2,
    tangent: Vec4,
    plaza: Vec4,
) -> (Vec2, Vec4) {
    let outer_h = plaza.w;
    if outer_h <= 0. {
        return (uv, tangent);
    }
    let rel = world_xz - plaza.xy();
    let abs_rel = rel.abs();
    let max_rel = abs_rel.x.max(abs_rel.y);

    if max_rel <= outer_h + COBBLE_SEAM_EPS_M {
        let r = rel.length().max(1e-4);
        let tiles = cobble_plaza_tiles(outer_h);
        let polar_uv = Vec2::new(cobble_sector_turn(rel) * tiles * COBBLE_TILE_M, r);
        let polar_t = Vec4::new(-rel.y / r, 0., rel.x / r, -1.);
        return (polar_uv, polar_t);
    }

    let ew_road = tangent.z.abs() > tangent.x.abs();
    if ew_road {
        if abs_rel.y <= outer_h + COBBLE_SEAM_EPS_M {
            let east = rel.x >= 0.;
            let along = abs_rel.x;
            let across = if east { rel.y } else { -rel.y };
            let quadrant = if east { 0. } else { 0.5 };
            let rect_t = if east {
                tangent
            } else {
                (-tangent.truncate()).extend(tangent.w)
            };
            return align_entering_road(rel, along, across, quadrant, outer_h, rect_t);
        }
        return (Vec2::new(rel.y, rel.x), tangent);
    }
    if abs_rel.x <= outer_h + COBBLE_SEAM_EPS_M {
        let south = rel.y >= 0.;
        let along = abs_rel.y;
        let across = if south { -rel.x } else { rel.x };
        let quadrant = if south { 0.25 } else { 0.75 };
        let rect_t = if south {
            (-tangent.truncate()).extend(-tangent.w)
        } else {
            tangent.truncate().extend(-tangent.w)
        };
        return align_entering_road(rel, along, across, quadrant, outer_h, rect_t);
    }
    (Vec2::new(rel.x, rel.y), tangent)
}

#[cfg(test)]
fn smoothstep_f32(lo: f32, hi: f32, x: f32) -> f32 {
    let t = ((x - lo) / (hi - lo)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

#[cfg(test)]
fn slab_interval(origin: f32, delta: f32, bmin: f32, bmax: f32) -> [f32; 2] {
    if delta.abs() < 1e-6 {
        if origin < bmin || origin > bmax {
            return [2., -2.];
        }
        return [-1e6, 1e6];
    }
    let inv = 1. / delta;
    let t0 = (bmin - origin) * inv;
    let t1 = (bmax - origin) * inv;
    [t0.min(t1), t0.max(t1)]
}

/// CPU mirror of `wall_blocker_visibility` in `gleam.wgsl`.
#[cfg(test)]
pub(crate) fn wall_blocker_visibility(
    origin: Vec3,
    seg: Vec3,
    seg_len: f32,
    b_xz: Vec4,
    b_y: Vec2,
) -> f32 {
    let ix = slab_interval(origin.x, seg.x, b_xz.x, b_xz.z);
    let iy = slab_interval(origin.y, seg.y, b_y.x, b_y.y);
    let iz = slab_interval(origin.z, seg.z, b_xz.y, b_xz.w);
    let t_enter = ix[0].max(iy[0].max(iz[0]));
    let t_exit = ix[1].min(iy[1].min(iz[1]));
    let t0 = t_enter.max(0.);
    let t1 = t_exit.min(1.);
    if t1 <= t0 {
        return 1.;
    }
    let span = t1 - t0;
    let pen_m = span * seg_len;
    if t_enter <= 0. {
        let depth_m = if t_exit <= 1. {
            if ix[1] <= iy[1] && ix[1] <= iz[1] {
                seg.x.abs() * span
            } else if iz[1] <= iy[1] {
                seg.z.abs() * span
            } else {
                seg.y.abs() * span
            }
        } else {
            pen_m
        };
        return 1.
            - smoothstep_f32(
                WALL_RECESS_ALLOW_M,
                WALL_RECESS_ALLOW_M + WALL_PENUMBRA_M,
                depth_m,
            );
    }
    1. - smoothstep_f32(0., WALL_PENUMBRA_M, pen_m)
}

/// CPU mirror of `lamp_wall_visibility` in `masonry.wesl`.
#[cfg(test)]
pub(crate) fn lamp_wall_visibility(
    point: Vec3,
    face: Vec3,
    lamp_pos: Vec3,
    blockers: &WallBlockers,
) -> f32 {
    let count = (blockers.count as usize).min(MAX_WALL_BLOCKERS);
    if count == 0 {
        return 1.;
    }
    let origin = point + face.normalize_or_zero() * WALL_SURFACE_BIAS_M;
    let seg = lamp_pos - origin;
    let seg_len = seg.length();
    if seg_len <= 1e-4 {
        return 1.;
    }
    let seg_min_xz = origin.xz().min(lamp_pos.xz());
    let seg_max_xz = origin.xz().max(lamp_pos.xz());
    let mut vis = 1_f32;
    for b in 0..count {
        let b_xz = blockers.xz[b];
        if seg_max_xz.x < b_xz.x
            || seg_min_xz.x > b_xz.z
            || seg_max_xz.y < b_xz.y
            || seg_min_xz.y > b_xz.w
        {
            continue;
        }
        let b_y = blockers.y[b].xy();
        vis = vis.min(wall_blocker_visibility(origin, seg, seg_len, b_xz, b_y));
        if vis <= 0.001 {
            return 0.;
        }
    }
    vis
}

/// CPU mirror of the house reflections in `masonry.wesl`. House sizes come from
/// the facade kit, so the tests can hold the shader's numbers to them.
#[cfg(test)]
mod house_mirror {
    use super::{
        MAX_WALL_BLOCKERS, PANES_PER_WALL, WALL_FOOTING_M, WallBlockers, slab_interval,
        smoothstep_f32,
    };
    use crate::facade;
    use bevy::prelude::*;

    pub(super) const FACADE_FADE_M: [f32; 2] = [9., 18.];
    pub(super) const FACADE_ROUGH_FADE: [f32; 2] = [0.16, 0.38];
    pub(super) const FACADE_EDGE_M: f32 = 0.1;
    pub(super) const FACADE_SPREAD: f32 = 0.9;
    pub(super) const FACADE_FOOT_M: f32 = 2.5;
    pub(super) const FACADE_FOOT_SHADE: f32 = 0.55;
    pub(super) const FACADE_PLASTER: Vec3 = Vec3::new(0.566, 0.491, 0.358);
    pub(super) const FACADE_BRICK: Vec3 = Vec3::new(0.275, 0.093, 0.063);
    pub(super) const FACADE_SLATE: Vec3 = Vec3::new(0.058, 0.063, 0.078);
    pub(super) const FACADE_SOFFIT: Vec3 = Vec3::new(0.078, 0.05, 0.045);
    pub(super) const FACADE_GABLE: Vec3 = Vec3::new(0.611, 0.479, 0.296);
    pub(super) const FACADE_DOOR: Vec3 = Vec3::new(0.173, 0.068, 0.047);
    pub(super) const FACADE_WOOD: Vec3 = Vec3::new(0.072, 0.042, 0.032);
    pub(super) const FACADE_STONE: Vec3 = Vec3::new(0.393, 0.368, 0.344);
    pub(super) const FACADE_IRON: Vec3 = Vec3::new(0.028, 0.03, 0.037);
    /// Brightest channel of the window glow that the setts can mirror.
    pub(super) const PANE_GLOW_CAP: f32 = 2.;

    /// Half-width per roof span and apex per rise of the prism under the lower slopes.
    pub(super) const FACADE_ROOF_LOWER: Vec2 = {
        let [(eave, _), (knee, knee_y), ..] = facade::ROOF_PROFILE_UPPER;
        Vec2::new(eave, knee_y * eave / (eave - knee))
    };
    /// The same for the prism under the upper slopes, which reaches the ridge.
    pub(super) const FACADE_ROOF_UPPER: Vec2 = {
        let [_, (knee, knee_y), (_, ridge), ..] = facade::ROOF_PROFILE_UPPER;
        Vec2::new(knee / (1. - knee_y), ridge)
    };
    pub(super) const FACADE_DOOR_RECT: Vec4 = Vec4::new(
        -facade::DOOR_OPENING_HALF_M,
        facade::STEP_TOP_M,
        facade::DOOR_OPENING_HALF_M,
        facade::DOOR_OPENING_TOP_M,
    );
    pub(super) const FACADE_FANLIGHT_RECT: Vec4 = Vec4::new(
        -facade::DOOR_OPENING_HALF_M - facade::FANLIGHT_GROW_M,
        facade::DOOR_OPENING_TOP_M - facade::DOOR_ARCH_RISE_M,
        facade::DOOR_OPENING_HALF_M + facade::FANLIGHT_GROW_M,
        facade::DOOR_OPENING_TOP_M + facade::FANLIGHT_GROW_M,
    );
    pub(super) const FACADE_LAMP_RECT: Vec4 = {
        let ([x, y, _], [w, h, _]) = (facade::PORCH_LAMP_M, facade::PORCH_LAMP_SIZE_M);
        Vec4::new(x - w / 2., y - h / 2., x + w / 2., y + h / 2.)
    };
    pub(super) const FACADE_LAMP_M: f32 = facade::PORCH_LAMP_M[2];
    /// Half-width at the wall, loss of half-width per metre out, and depth.
    pub(super) const FACADE_ORIEL: Vec3 = {
        let [back, front, depth] = facade::ORIEL_BODY_M;
        Vec3::new(back, (back - front) / depth, depth)
    };
    pub(super) const FACADE_ORIEL_SPAN: Vec2 =
        Vec2::new(facade::ORIEL_FOOT_M, facade::ORIEL_HEAD_GAP_M);
    /// Half-widths of the glass: both edges of a canted light, then the front light.
    pub(super) const FACADE_ORIEL_GLASS: Vec3 = {
        let ([[outer, _], [inner, _]], [from, to]) =
            (facade::ORIEL_CANT_M, facade::ORIEL_CANT_GLASS);
        Vec3::new(
            -outer - (inner - outer) * from,
            -outer - (inner - outer) * to,
            facade::ORIEL_LIGHT_HALF_M + facade::PANE_GROW_M,
        )
    };
    pub(super) const FACADE_DECK_M: f32 = facade::DECK_TOP_M - facade::DECK_THICKNESS_M;
    pub(super) const FACADE_DECK_RECT: Vec4 = {
        let half = facade::BALCONY_HALF_M + facade::DECK_LIP_M;
        Vec4::new(-half, 0., half, facade::BALCONY_M)
    };
    pub(super) const FACADE_RAIL_RECT: Vec4 = Vec4::new(
        -facade::BALCONY_HALF_M,
        facade::DECK_TOP_M,
        facade::BALCONY_HALF_M,
        facade::DECK_TOP_M + facade::RAIL_M,
    );
    pub(super) const FACADE_RAIL_M: f32 = facade::BALCONY_M - facade::RAIL_POST_M / 2.;
    pub(super) const FACADE_RAIL_COVER: f32 = 0.28;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum HousePart {
        Side,
        Front,
        Soffit,
        Gable,
        Slate,
        Oriel,
    }

    /// The nearest part of house `b`, the distance to it and the whole house's coverage.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(super) struct HouseHit {
        pub b: usize,
        pub part: HousePart,
        pub enter: f32,
        pub cover: f32,
    }

    impl HouseHit {
        fn open(b: usize) -> Self {
            Self {
                b,
                part: HousePart::Side,
                enter: FACADE_FADE_M[1],
                cover: 0.,
            }
        }

        fn with_part(self, part: HousePart, enter: f32, cover: f32) -> Self {
            let mut next = self;
            next.cover = self.cover.max(cover);
            if cover > 0. && enter < self.enter {
                next.part = part;
                next.enter = enter;
            }
            next
        }
    }

    pub(super) fn facade_blur(rough: f32, travel: f32) -> f32 {
        FACADE_EDGE_M + FACADE_SPREAD * rough * rough * travel
    }

    fn box_cover(at: Vec2, half_m: f32, rect: Vec4) -> f32 {
        let span = ((at + half_m).min(rect.zw()) - (at - half_m).max(rect.xy())).max(Vec2::ZERO);
        let share = span / (2. * half_m);
        share.x * share.y
    }

    fn pane_cover(at: Vec2, half_m: f32, panes: &[Vec4; PANES_PER_WALL]) -> f32 {
        let mut cover = 0.;
        for &pane in panes {
            cover += box_cover(at, half_m, pane);
        }
        cover.min(1.)
    }

    fn part_cover(inset: f32, rough: f32, enter: f32) -> f32 {
        smoothstep_f32(0., facade_blur(rough, enter), inset)
            * (1. - smoothstep_f32(FACADE_FADE_M[0], FACADE_FADE_M[1], enter))
    }

    fn with_roof_prism(house: HouseHit, at: Vec3, ray: Vec3, rough: f32, size: Vec3) -> HouseHit {
        let u = Vec2::new(at.x, ray.x) / size.x;
        let v = Vec2::new(at.y, ray.y) / size.y;
        let east = slab_interval(v.x + u.x, v.y + u.y, -1., 1.);
        let west = slab_interval(v.x - u.x, v.y - u.y, -1., 1.);
        let rise = slab_interval(v.x, v.y, 0., 1.);
        let ends = slab_interval(at.z, ray.z, -size.z, size.z);
        let enter = east[0].max(west[0]).max(rise[0].max(ends[0]));
        let leave = east[1].min(west[1]).min(rise[1].min(ends[1]));
        if enter <= 0. || leave <= enter {
            return house;
        }
        let inner = at + ray * (0.5 * (enter + leave));
        let slope = (1. - inner.y / size.y - inner.x.abs() / size.x) / (1. / size.xy()).length();
        let inset = slope.min(size.z - inner.z.abs());
        let part = if enter <= ends[0] {
            HousePart::Gable
        } else if enter <= rise[0] {
            HousePart::Soffit
        } else {
            HousePart::Slate
        };
        house.with_part(part, enter, part_cover(inset, rough, enter))
    }

    fn with_roof(
        house: HouseHit,
        origin: Vec3,
        ray: Vec3,
        rough: f32,
        b_xz: Vec4,
        b_y: Vec4,
    ) -> HouseHit {
        let centre = 0.5 * (b_xz.xy() + b_xz.zw());
        let reach = 0.5 * (b_xz.zw() - b_xz.xy()) + facade::EAVE_M;
        let at = origin - Vec3::new(centre.x, b_y.y, centre.y);
        let mut hit = house;
        let soffit_m = -at.y / ray.y.max(1e-6);
        let under = reach - (at.xz() + ray.xz() * soffit_m).abs();
        let inset = under.min_element() * ray.y;
        if soffit_m > 0. && inset > 0. {
            let cover = part_cover(inset, rough, soffit_m);
            hit = hit.with_part(HousePart::Soffit, soffit_m, cover);
        }
        let size = Vec2::new(2. * reach.x, b_y.w - b_y.y);
        for prism in [FACADE_ROOF_LOWER, FACADE_ROOF_UPPER] {
            hit = with_roof_prism(hit, at, ray, rough, (size * prism).extend(reach.y));
        }
        hit
    }

    pub(super) fn oriel_x(b: usize, blockers: &WallBlockers) -> f32 {
        let (b_xz, plain) = (blockers.xz[b], blockers.panes[b][2]);
        b_xz.x + b_xz.z - 0.5 * (plain.x + plain.z)
    }

    fn with_oriel(
        house: HouseHit,
        origin: Vec3,
        ray: Vec3,
        rough: f32,
        blockers: &WallBlockers,
    ) -> HouseHit {
        let b_y = blockers.y[house.b];
        let at = origin
            - Vec3::new(
                oriel_x(house.b, blockers),
                b_y.x + WALL_FOOTING_M,
                blockers.xz[house.b].w,
            );
        let cant = FACADE_ORIEL.y * Vec2::new(at.z, ray.z);
        let half = FACADE_ORIEL.x;
        let east = slab_interval(cant.x + at.x, cant.y + ray.x, -half, half);
        let west = slab_interval(cant.x - at.x, cant.y - ray.x, -half, half);
        let deep = slab_interval(at.z, ray.z, 0., FACADE_ORIEL.z);
        let top = b_y.y - b_y.x - WALL_FOOTING_M - FACADE_ORIEL_SPAN.y;
        let tall = slab_interval(at.y, ray.y, FACADE_ORIEL_SPAN.x, top);
        let enter = east[0].max(west[0]).max(deep[0].max(tall[0]));
        let leave = east[1].min(west[1]).min(deep[1].min(tall[1]));
        if enter <= 0. || leave <= enter {
            return house;
        }
        let inner = at + ray * (0.5 * (enter + leave));
        let side = (FACADE_ORIEL.x - FACADE_ORIEL.y * inner.z - inner.x.abs())
            / Vec2::new(1., FACADE_ORIEL.y).length();
        let inset = side.min(FACADE_ORIEL.z - inner.z);
        house.with_part(HousePart::Oriel, enter, part_cover(inset, rough, enter))
    }

    pub(super) fn house_hit(
        b: usize,
        origin: Vec3,
        ray: Vec3,
        rough: f32,
        blockers: &WallBlockers,
    ) -> HouseHit {
        let (b_xz, b_y) = (blockers.xz[b], blockers.y[b]);
        let roofed = b_y.w > b_y.y;
        let mut hit = HouseHit::open(b);
        let ix = slab_interval(origin.x, ray.x, b_xz.x, b_xz.z);
        let iy = slab_interval(origin.y, ray.y, b_y.x, b_y.y);
        let iz = slab_interval(origin.z, ray.z, b_xz.y, b_xz.w);
        let enter = ix[0].max(iy[0].max(iz[0]));
        let leave = ix[1].min(iy[1].min(iz[1]));
        if enter > 0. && leave > enter {
            let inner = origin + ray * (0.5 * (enter + leave));
            let side = (inner.xz() - b_xz.xy()).min(b_xz.zw() - inner.xz());
            let eave = if roofed { side.x } else { b_y.y - inner.y };
            let part = if ray.z < 0. && enter <= iz[0] {
                HousePart::Front
            } else {
                HousePart::Side
            };
            let cover = part_cover(side.min_element().min(eave), rough, enter);
            hit = hit.with_part(part, enter, cover);
        }
        if roofed {
            hit = with_roof(hit, origin, ray, rough, b_xz, b_y);
        }
        let plain = blockers.panes[b][2];
        if plain.z > plain.x {
            hit = with_oriel(hit, origin, ray, rough, blockers);
        }
        hit
    }

    /// Premultiplied colour and coverage of one house, then its share of lit glass.
    pub(super) fn house_look(
        hit: HouseHit,
        origin: Vec3,
        ray: Vec3,
        rough: f32,
        blockers: &WallBlockers,
    ) -> (Vec4, f32) {
        if hit.cover <= 0. {
            return (Vec4::ZERO, 0.);
        }
        let (b_xz, b_y, panes) = (
            blockers.xz[hit.b],
            blockers.y[hit.b],
            &blockers.panes[hit.b],
        );
        let door = Vec3::new(0.5 * (b_xz.x + b_xz.z), b_y.x + WALL_FOOTING_M, b_xz.w);
        let local = origin - door;
        let at = local + ray * hit.enter;
        let seen = origin.xy() + ray.xy() * hit.enter;
        let blur = facade_blur(rough, hit.enter);
        let mut lit = 0.;
        let mut tint = match hit.part {
            HousePart::Side | HousePart::Front => {
                let wall = if seen.y < b_y.z {
                    FACADE_BRICK
                } else {
                    FACADE_PLASTER
                };
                if hit.part == HousePart::Front {
                    lit = pane_cover(seen, blur, panes)
                        + box_cover(at.xy(), blur, FACADE_FANLIGHT_RECT);
                    wall.lerp(FACADE_DOOR, box_cover(at.xy(), blur, FACADE_DOOR_RECT))
                } else {
                    wall
                }
            }
            HousePart::Soffit => FACADE_SOFFIT * FACADE_FOOT_SHADE,
            HousePart::Gable => FACADE_GABLE,
            HousePart::Slate => FACADE_SLATE,
            HousePart::Oriel => {
                let bay = seen - Vec2::X * oriel_x(hit.b, blockers);
                let glass = |half: f32| {
                    box_cover(bay, blur, Vec4::new(-half, panes[2].y, half, panes[2].w))
                };
                lit = glass(FACADE_ORIEL_GLASS.x) - glass(FACADE_ORIEL_GLASS.y)
                    + glass(FACADE_ORIEL_GLASS.z);
                FACADE_WOOD
            }
        };
        lit = lit.clamp(0., 1.);
        tint *= FACADE_FOOT_SHADE.lerp(1., smoothstep_f32(0., FACADE_FOOT_M, ray.y * hit.enter));
        if ray.z < 0. {
            // Cover of a rectangle that the ray crosses after `travel` metres.
            let crossed = |travel: f32, at: Vec2, rect: Vec4| {
                if travel < 0. {
                    return 0.;
                }
                box_cover(at, facade_blur(rough, travel), rect)
            };
            let outward = ray.z.min(-1e-6);
            if panes[3].z > panes[3].x {
                let rail_m = (FACADE_RAIL_M - local.z) / outward;
                let deck_m = (FACADE_DECK_M - local.y) / ray.y.max(1e-6);
                let rail_at = local.xy() + ray.xy() * rail_m;
                let deck_at = local.xz() + ray.xz() * deck_m;
                // Neither shows when the ray meets the house before it reaches them.
                let ahead = |travel: f32, at: Vec2, rect: Vec4| {
                    if travel > hit.enter {
                        return 0.;
                    }
                    crossed(travel, at, rect)
                };
                let rail = FACADE_RAIL_COVER * ahead(rail_m, rail_at, FACADE_RAIL_RECT);
                let deck = ahead(deck_m, deck_at, FACADE_DECK_RECT);
                tint = tint
                    .lerp(FACADE_IRON, rail)
                    .lerp(FACADE_STONE * FACADE_FOOT_SHADE, deck);
                lit *= (1. - rail) * (1. - deck);
            }
            let lamp_m = (FACADE_LAMP_M - local.z) / outward;
            let lamp_at = local.xy() + ray.xy() * lamp_m;
            lit = lit.lerp(1., crossed(lamp_m, lamp_at, FACADE_LAMP_RECT));
        }
        (tint.extend(1.) * hit.cover, lit * hit.cover)
    }

    /// The houses, then the glow of their lit glass.
    pub(super) fn facade_mirror(
        origin: Vec3,
        ray: Vec3,
        rough: f32,
        blockers: &WallBlockers,
        emission: Vec3,
    ) -> (Vec4, Vec3) {
        let count = (blockers.count as usize).min(MAX_WALL_BLOCKERS);
        let reach = FACADE_FADE_M[1] + 1.5 * facade::EAVE_M;
        let (mut near, mut far) = (HouseHit::open(0), HouseHit::open(0));
        for b in 0..count {
            let b_xz = blockers.xz[b];
            let gap = (b_xz.xy() - origin.xz())
                .max(origin.xz() - b_xz.zw())
                .max(Vec2::ZERO);
            let gap2 = gap.length_squared();
            if gap2 <= 0. {
                return (Vec4::ZERO, Vec3::ZERO);
            }
            if gap2 >= reach * reach {
                continue;
            }
            let hit = house_hit(b, origin, ray, rough, blockers);
            if hit.cover <= 0. || hit.enter >= far.enter {
                continue;
            }
            if hit.enter < near.enter {
                (near, far) = (hit, near);
            } else {
                far = hit;
            }
        }
        let [(front, front_lit), (back, back_lit)] =
            [near, far].map(|hit| house_look(hit, origin, ray, rough, blockers));
        let walls = front + back * (1. - front.w);
        if emission.max_element() <= 0. {
            return (walls, Vec3::ZERO);
        }
        let emission = emission * (PANE_GLOW_CAP / emission.max_element()).min(1.);
        (walls, emission * (front_lit + back_lit * (1. - front.w)))
    }

    /// CPU mirror of `polish`, the share of `facade_mirror` that wet setts show.
    pub(super) fn facade_polish(near_cobble: f32, puddle: f32, rough: f32, rise: f32) -> f32 {
        near_cobble
            * puddle
            * smoothstep_f32(0., 0.05, rise)
            * (1. - smoothstep_f32(FACADE_ROUGH_FADE[0], FACADE_ROUGH_FADE[1], rough))
    }
}

/// Inspects spawned cobble `RegionVisual` meshes to extract the active plaza's
/// `(center_x, center_z, 0, outer_half_m)` without heap allocation.
fn detect_plaza(
    materials: &Assets<Masonry>,
    meshes: &Assets<Mesh>,
    paving: &Query<(&Transform, &Mesh3d, &MeshMaterial3d<Masonry>), With<RegionVisual>>,
) -> Vec4 {
    let mut centre = Vec2::ZERO;
    let mut outer_h = 0_f32;
    for (transform, mesh_handle, mat_handle) in paving {
        let Some(mat) = materials.get(&mat_handle.0) else {
            continue;
        };
        if mat.extension.pooling <= 0.9 {
            continue;
        }
        let Some(mesh) = meshes.get(&mesh_handle.0) else {
            continue;
        };
        let Some(positions) = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .and_then(|values| values.as_float3())
        else {
            continue;
        };
        if positions.is_empty() {
            continue;
        }
        let (mut min_x, mut max_x) = (f32::INFINITY, f32::NEG_INFINITY);
        let (mut min_z, mut max_z) = (f32::INFINITY, f32::NEG_INFINITY);
        for &[x, _, z] in positions {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_z = min_z.min(z);
            max_z = max_z.max(z);
        }
        let size_x = (max_x - min_x) * transform.scale.x.abs();
        let size_z = (max_z - min_z) * transform.scale.z.abs();
        if size_x > 1. && size_z > 1. && (size_x - size_z).abs() < 0.05 {
            let half = 0.25 * (size_x + size_z);
            centre = Vec2::new(
                transform.translation.x + 0.5 * (min_x + max_x) * transform.scale.x,
                transform.translation.z + 0.5 * (min_z + max_z) * transform.scale.z,
            );
            // The inlay rings have more vertices and sit inside the border.
            if positions.len() <= 8 {
                outer_h = outer_h.max(half);
            }
        }
    }
    if outer_h <= 0. {
        return Vec4::ZERO;
    }
    Vec4::new(centre.x, centre.y, 0., outer_h)
}

#[derive(Default)]
pub(crate) struct SoakState {
    weather: Option<(f32, f32, f32, Vec3)>,
    mask: Option<Handle<Image>>,
    region: Option<RegionId>,
    plaza: Vec4,
    blockers: WallBlockers,
    /// Scratch space for [`refresh`].
    stale: Vec<AssetId<Masonry>>,
}

/// Keeps every `Masonry` material synced with rain and wetness, noir shadow
/// contrast, plaza cobble seam alignment, opaque building wall blockers for
/// gaslamps, and the rain exposure mask of the region's roofs.
/// Steady-state frames skip the material scan via change detection.
pub(crate) fn soak(
    (shade, glow, style): (
        Res<Shade>,
        Option<Res<PaneGlow>>,
        Option<Res<RenderStyleMode>>,
    ),
    materials: Option<ResMut<Assets<Masonry>>>,
    valley: Option<Res<Valley>>,
    meshes: Option<Res<Assets<Mesh>>>,
    paving: Query<(&Transform, &Mesh3d, &MeshMaterial3d<Masonry>), With<RegionVisual>>,
    mut last: Local<SoakState>,
    images: Option<ResMut<Assets<Image>>>,
) {
    let Some(mut materials) = materials else {
        return;
    };
    let glow = glow.map_or(Vec3::ZERO, |glow| glow.0);
    let style = style.map_or_else(RenderStyleMode::default, |style| *style);
    let night = styled_nocturne(shade.time, style);
    let weather = (shade.wet, shade.rain, night, glow);
    let current_region = valley.as_ref().map(|v| v.id);
    let plaza_missing = last.plaza.w <= 0.
        && valley.as_ref().is_some_and(|v| !v.houses.is_empty())
        && !paving.is_empty();
    let reroofed = last.region != current_region || valley.as_ref().is_some_and(|v| v.is_changed());
    let region_dirty = reroofed || plaza_missing;
    if last.weather == Some(weather) && !region_dirty && !materials.is_changed() {
        return;
    }
    last.weather = Some(weather);
    // Only new roofs bake and upload a mask; a missing plaza does not.
    if reroofed {
        last.mask = valley
            .as_deref()
            .filter(|v| !v.houses.is_empty())
            .zip(images)
            .map(|(v, mut images)| {
                let cover = atmosphere::bake_rain_mask(&v.houses);
                images.add(mask_image(RAIN_MASK_SIDE, &cover))
            });
    }
    if region_dirty {
        last.region = current_region;
        last.plaza = meshes
            .as_deref()
            .map_or(Vec4::ZERO, |m| detect_plaza(&materials, m, &paving));
        let focus = (last.plaza.w > 0.).then_some(last.plaza.xy());
        last.blockers = valley.as_deref().map_or_else(WallBlockers::default, |v| {
            pack_wall_blockers(&v.houses, focus)
        });
    }
    let plaza = last.plaza;
    let blockers = last.blockers;
    let mask = last.mask.clone().unwrap_or(OPEN_SKY);
    // Only setts mirror the houses, so only they follow the windows.
    let setts_of = |weathered: &Weathered| {
        if weathered.pooling > 0.9 {
            (plaza, weather.3.extend(0.), &blockers.panes)
        } else {
            const NO_PANES: [[Vec4; PANES_PER_WALL]; MAX_WALL_BLOCKERS] =
                [[Vec4::ZERO; PANES_PER_WALL]; MAX_WALL_BLOCKERS];
            (Vec4::ZERO, Vec4::ZERO, &NO_PANES)
        }
    };
    let blocker_meta = UVec4::new(blockers.count, 0, 0, 0);
    refresh(
        &mut materials,
        &mut last.stale,
        |weathered| {
            let (plaza, pane_glow, pane_rects) = setts_of(weathered);
            weathered.wet != weather.0
                || weathered.rain != weather.1
                || weathered.nocturne != weather.2
                || weathered.rain_mask != mask
                || weathered.plaza != plaza
                || weathered.pane_glow != pane_glow
                || weathered.pane_rects != *pane_rects
                || weathered.blocker_meta != blocker_meta
                || weathered.blocker_xz != blockers.xz
                || weathered.blocker_y != blockers.y
        },
        |weathered| {
            let (plaza, pane_glow, pane_rects) = setts_of(weathered);
            weathered.wet = weather.0;
            weathered.rain = weather.1;
            weathered.nocturne = weather.2;
            weathered.rain_mask = mask.clone();
            weathered.plaza = plaza;
            weathered.pane_glow = pane_glow;
            weathered.pane_rects = *pane_rects;
            weathered.blocker_meta = blocker_meta;
            weathered.blocker_xz = blockers.xz;
            weathered.blocker_y = blockers.y;
        },
    );
}

/// Applies `change` to the materials that `differs` picks and no others, so
/// unchanged ones aren't uploaded again or copied to find that out. `stale` is
/// scratch space the caller keeps, so a weather transition doesn't allocate
/// every frame.
pub(crate) fn refresh(
    materials: &mut ResMut<Assets<Masonry>>,
    stale: &mut Vec<AssetId<Masonry>>,
    differs: impl Fn(&Weathered) -> bool,
    change: impl Fn(&mut Weathered),
) {
    stale.clear();
    stale.extend(
        materials
            .iter()
            .filter(|(_, material)| differs(&material.extension))
            .map(|(id, _)| id),
    );
    for id in stale.drain(..) {
        if let Some(mut material) = materials.get_mut(id) {
            change(&mut material.extension);
        }
    }
}

/// Texture axes on a flat face: along the course, and up the image.
fn course(normal: Vec3) -> [Vec3; 2] {
    let right = if normal.y.abs() > 0.95 {
        Vec3::X
    } else {
        Vec3::Y.cross(normal)
    };
    let right = right.reject_from_normalized(normal).normalize();
    [right, normal.cross(right)]
}

/// Texture axes with the wood grain up the image, along the longest of
/// `lengths` that is not end-on to the face.
fn grain(normal: Vec3, lengths: &[Vec3]) -> [Vec3; 2] {
    lengths
        .iter()
        .map(|axis| axis.reject_from_normalized(normal))
        .find(|along| along.length() > 0.3)
        .map(|along| {
            let up = along.normalize();
            [up.cross(normal), up]
        })
        .unwrap_or_else(|| course(normal))
}

/// Directions to try as the length of a piece, longest first.
fn lengths(points: &[[f32; 3]], normals: &[[f32; 3]]) -> Vec<Vec3> {
    const DIRECTIONS: usize = 16;
    let mut axes = vec![Vec3::Y, Vec3::X, Vec3::Z];
    for &normal in normals {
        let normal = Vec3::from(normal);
        if axes.len() == DIRECTIONS {
            break;
        }
        if axes.iter().all(|axis| axis.dot(normal).abs() < 0.99) {
            axes.push(normal);
        }
    }
    let count = points.len() as f32;
    let centre = points.iter().map(|&p| Vec3::from(p)).sum::<Vec3>() / count;
    // A leaning beam reaches further along Y than along itself, but it spreads
    // most along itself. Whole square millimetres, so ties keep their order.
    let spread_mm2 = |axis: &Vec3| {
        let sum: f32 = points
            .iter()
            .map(|&p| axis.dot(Vec3::from(p) - centre).powi(2))
            .sum();
        (sum / count * 1e6).round() as i64
    };
    axes.sort_by_cached_key(|axis| -spread_mm2(axis));
    axes
}

/// Lays texture coordinates in metres and tangents over a flat-shaded mesh.
/// `grained` runs the image's up axis along each piece, for wood.
pub(crate) fn clad(mesh: &mut Mesh, grained: bool) {
    let read = |attribute| {
        mesh.attribute(attribute)
            .and_then(|values| values.as_float3())
            .expect("clad meshes carry positions and normals")
    };
    let points = read(Mesh::ATTRIBUTE_POSITION);
    let normals = read(Mesh::ATTRIBUTE_NORMAL);
    let lengths = if grained {
        lengths(points, normals)
    } else {
        vec![]
    };
    let (uvs, tangents): (Vec<_>, Vec<_>) = points
        .iter()
        .zip(normals)
        .map(|(&point, &normal)| {
            let (point, normal) = (Vec3::from(point), Vec3::from(normal));
            let [right, up] = if grained {
                grain(normal, &lengths)
            } else {
                course(normal)
            };
            (
                [point.dot(right), -point.dot(up)],
                right.extend(1.).to_array(),
            )
        })
        .unzip();
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_TANGENT, tangents);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{house_mirror::*, *};
    use crate::facade::{Finish, Kit, cuboid};
    use bevy::{
        ecs::system::RunSystemOnce,
        mesh::{MeshVertexAttribute, VertexAttributeValues::*},
    };
    use elnath_sim::{Weather, WorldClock};

    pub(crate) fn floats<const N: usize>(
        mesh: &Mesh,
        attribute: MeshVertexAttribute,
    ) -> Vec<[f32; N]> {
        let flat = match mesh.attribute(attribute).unwrap() {
            Float32x2(values) => values.concat(),
            Float32x3(values) => values.concat(),
            Float32x4(values) => values.concat(),
            _ => panic!("float attribute"),
        };
        flat.as_chunks::<N>().0.to_vec()
    }

    #[test]
    fn edges_do_not_read_the_next_surface_from_the_prepass() {
        let mut defs = vec!["LOAD_PREPASS_NORMALS".into(), "NORMAL_PREPASS".into()];
        sample_own_normals(&mut defs);
        assert_eq!(defs, [ShaderDefVal::from("NORMAL_PREPASS")]);
    }

    /// Bevy's own tangents, which the normal map convention follows.
    pub(crate) fn assert_reference_tangents(mesh: &Mesh, tolerance: f32) {
        let ours = floats::<4>(mesh, Mesh::ATTRIBUTE_TANGENT);
        let mut reference = mesh.clone();
        reference.remove_attribute(Mesh::ATTRIBUTE_TANGENT);
        reference.generate_tangents().unwrap();
        let reference = floats::<4>(&reference, Mesh::ATTRIBUTE_TANGENT);
        for (a, b) in ours.iter().zip(&reference) {
            let (a, b) = (Vec4::from(*a), Vec4::from(*b));
            // No triangle uses this vertex.
            if b.xyz() == Vec3::ZERO {
                continue;
            }
            assert!((a - b).abs().max_element() < tolerance, "{a} {b}");
        }
    }

    fn turned_block(finish: Finish) -> Mesh {
        let pose = Transform::from_xyz(3., 1., -2.).with_rotation(Quat::from_euler(
            EulerRot::YXZ,
            0.7,
            0.4,
            0.2,
        ));
        let mut kit = Kit::default();
        kit.shape("block", finish, |brush| {
            cuboid(brush, pose, Vec3::new(0.3, 2., 0.5), 0xffffff)
        });
        kit.0.remove(0).mesh
    }

    #[test]
    fn cladding_tangents_match_the_generator() {
        for finish in [Finish::Stone, Finish::Timber] {
            assert_reference_tangents(&turned_block(finish), 1e-3);
        }
    }

    #[test]
    fn cladding_is_in_metres_and_wood_grain_follows_the_length() {
        for finish in [Finish::Stone, Finish::Timber] {
            let mesh = turned_block(finish);
            let points = floats::<3>(&mesh, Mesh::ATTRIBUTE_POSITION);
            let uvs = floats::<2>(&mesh, Mesh::ATTRIBUTE_UV_0);
            for (corner, uv) in points.as_chunks::<3>().0.iter().zip(uvs.as_chunks::<3>().0) {
                for (a, b) in [(0, 1), (1, 2)] {
                    let metres = Vec3::from(corner[a]).distance(corner[b].into());
                    let laid = Vec2::from(uv[a]).distance(uv[b].into());
                    assert!((metres - laid).abs() < 1e-3);
                }
            }
        }
        // The block is 2 m long, and only V may run that far.
        let uvs = floats::<2>(&turned_block(Finish::Timber), Mesh::ATTRIBUTE_UV_0);
        for face in uvs.as_chunks::<3>().0 {
            let across = face.iter().map(|uv| uv[0]);
            let span = across.clone().fold(f32::MIN, f32::max) - across.fold(f32::MAX, f32::min);
            assert!(span < 0.6, "{span}");
        }
    }

    #[test]
    fn sheets_load_as_the_generator_documents() {
        for sheet in &SHEETS {
            let images = sheet.images();
            for (i, image) in images.iter().enumerate() {
                assert_eq!(image.texture_descriptor.format.is_srgb(), i == 0);
                assert_eq!(image.texture_descriptor.mip_level_count, 10);
            }
            // The last mip still holds the documented mean light, to one sRGB step.
            let [r, g, b, _] = *images[0].data.as_ref().unwrap().last_chunk().unwrap();
            for (texel, mean) in [r, g, b].into_iter().zip(sheet.mean.to_array()) {
                let step = |v: f32| Srgba::gamma_function(v / 255.);
                let texel = texel as f32;
                assert!(
                    (step(texel - 1.)..=step(texel + 1.)).contains(&mean),
                    "{texel} {mean}"
                );
            }
        }
        for stuff in [Stuff::Cobble, Stuff::Brick, Stuff::Slate, Stuff::Timber] {
            let base = stuff.material().base;
            assert_eq!((base.metallic, base.perceptual_roughness), (1., 1.));
            assert!(base.normal_map_texture.is_some() && !base.flip_normal_map_y);
            assert_eq!(base.occlusion_texture, base.metallic_roughness_texture);
        }
    }

    #[test]
    fn every_stone_soaks_and_dries_with_the_weather() {
        let mut app = App::new();
        app.init_resource::<Assets<Masonry>>()
            .add_systems(Update, soak);
        for (weather, wet) in [
            (Weather::Storm, 1.),
            (Weather::Rain, 0.7),
            (Weather::Clear, 0.),
        ] {
            let clock = WorldClock::at(42, 0);
            app.insert_resource(Shade::from(WorldClock { weather, ..clock }));
            app.update();
            // Stone streamed in later catches up on the next frame.
            app.world_mut()
                .resource_mut::<Assets<Masonry>>()
                .add(Stuff::Cobble.material());
            app.update();
            let materials = app.world().resource::<Assets<Masonry>>();
            assert!(!materials.is_empty());
            assert!(
                materials
                    .iter()
                    .all(|(_, stone)| stone.extension.wet == wet)
            );
        }
    }

    #[test]
    fn only_paving_and_ledges_hold_puddles_and_iron_never_darkens() {
        assert_eq!(Stuff::Cobble.weathered().pooling, 1.);
        for stuff in [Stuff::Brick, Stuff::Plaster, Stuff::Slate, Stuff::Timber] {
            assert_eq!(stuff.weathered().pooling, 0., "{stuff:?}");
            assert!(stuff.weathered().porosity > 0., "{stuff:?}");
        }
        assert_eq!(Stuff::Iron.weathered().porosity, 0.);
    }

    #[test]
    fn iron_mask_draws_the_iron_material_inside_another_finish() {
        let shader = include_str!("masonry.wesl");
        let iron = Stuff::Iron.material();
        assert_eq!(iron.base.base_color, LinearRgba::WHITE.into());
        let wash = "(0.84 + 0.32 * patches)";
        let block = [
            format!("    var albedo = surface.material.base_color.rgb * {wash};"),
            "    var porosity = masonry.porosity;".into(),
            "    // Vertex alpha 0 marks bare iron inside another finish, such as the shop".into(),
            "    // badge in its plaster banner. It takes the constants of Stuff::Iron.".into(),
            "    @if(VERTEX_COLORS) {".into(),
            "        if in.color.a < 0.5 {".into(),
            format!("            albedo = in.color.rgb * {wash};"),
            "            surface.N = face;".into(),
            format!(
                "            surface.material.perceptual_roughness = {:?};",
                iron.base.perceptual_roughness
            ),
            format!(
                "            surface.material.metallic = {:?};",
                iron.base.metallic
            ),
            "            orm_occlusion = 1.0;".into(),
            format!("            porosity = {:?};", iron.extension.porosity),
            "        }".into(),
            "    }".into(),
        ]
        .join("\n");
        let shader = shader.replace("\r\n", "\n");
        assert_eq!(shader.matches(&block).count(), 1, "{block}");
        // One mask, and rain reads the porosity it may have cleared.
        assert_eq!(shader.matches("in.color").count(), 2);
        assert_eq!(shader.matches("masonry.porosity").count(), 1);
        let (before, after) = shader.split_once(&block).unwrap();
        assert!(!before.contains("porosity *"));
        assert!(after.contains("albedo *= 1.0 - porosity * film * mix(0.36, 0.52, puddle);"));
    }

    #[test]
    fn weathered_uniform_keeps_binding_and_field_offsets() {
        use bevy::render::render_resource::ShaderType;

        // Check the actual uniform generated by Bevy's AsBindGroup derive.
        type Uniform = _WeatheredAsBindGroupUniformStructBindGroup100<'static>;
        assert_eq!(Uniform::min_size().get(), 1648);
        assert_eq!(
            std::array::from_fn(|i| Uniform::METADATA.offset(i)),
            [0, 32, 36, 40, 44, 48, 64, 80, 336, 592, 608, 624]
        );
        let (fields, binding) = include_str!("masonry.wesl")
            .split_once("struct Weathered {")
            .unwrap()
            .1
            .split_once('}')
            .unwrap();
        let fields = fields
            .lines()
            .map(str::trim)
            .filter(|l| l.contains(':') && !l.starts_with("//"));
        assert!(fields.eq([
            "air: Air,",
            "wet: f32,",
            "porosity: f32,",
            "pooling: f32,",
            "nocturne: f32,",
            "plaza: vec4<f32>,",
            "blocker_meta: vec4<u32>,",
            "blocker_xz: array<vec4<f32>, 16>,",
            "blocker_y: array<vec4<f32>, 16>,",
            "rain: f32,",
            "pane_glow: vec4<f32>,",
            "pane_rects: array<array<vec4<f32>, 4>, 16>,",
        ]));
        let shader = include_str!("masonry.wesl");
        for line in [
            "@group(constants::MATERIAL_BIND_GROUP) @binding(101) var rain_mask: texture_2d<u32>;"
                .to_owned(),
            format!("const RAIN_MASK_CELL_M = {};", atmosphere::RAIN_MASK_CELL_M),
        ] {
            assert!(shader.contains(&line), "{line}");
        }
        assert!(binding.trim_start().starts_with(
            "@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> masonry: Weathered;"
        ));
    }

    #[test]
    fn only_falling_rain_in_the_open_raises_rings() {
        let shader = include_str!("masonry.wesl");
        for term in [
            "let open_sky = mix(1.0, rain_reach, level);",
            "let film = masonry.wet * open_sky * ",
            "puddle *= open_sky;",
            "* masonry.rain * step(0.999, rain_reach);",
        ] {
            assert_eq!(shader.matches(term).count(), 1, "{term}");
        }
        let mut app = App::new();
        app.init_resource::<Assets<Masonry>>()
            .add_systems(Update, soak);
        let stone = app
            .world_mut()
            .resource_mut::<Assets<Masonry>>()
            .add(Stuff::Cobble.material());
        // Rain has stopped while the paving is still wet.
        let mut shade = Shade::from(WorldClock {
            weather: Weather::Rain,
            ..WorldClock::at(42, 0)
        });
        for rain in [1., 0.] {
            shade.rain = rain;
            app.insert_resource(shade);
            app.update();
            let materials = app.world().resource::<Assets<Masonry>>();
            let stone = &materials.get(&stone).unwrap().extension;
            assert_eq!((stone.rain, stone.wet), (rain, 0.7));
        }
    }

    #[test]
    fn a_region_swap_replaces_the_rain_mask_once() {
        let valley = |seed| {
            let region = RegionId { seed, x: 0, z: 0 };
            Valley::new(&elnath_worldgen::generate(region).unwrap().region)
        };
        let mut app = App::new();
        app.init_resource::<Assets<Masonry>>()
            .init_resource::<Assets<Image>>()
            .insert_resource(Shade::from(WorldClock {
                weather: Weather::Storm,
                ..WorldClock::at(42, 0)
            }))
            .add_systems(Update, soak);
        let stone = app
            .world_mut()
            .resource_mut::<Assets<Masonry>>()
            .add(Stuff::Cobble.material());
        let mask = |app: &App| {
            let materials = app.world().resource::<Assets<Masonry>>();
            materials.get(&stone).unwrap().extension.rain_mask.clone()
        };
        let bytes = |app: &App, handle: &Handle<Image>| {
            let images = app.world().resource::<Assets<Image>>();
            let image = images.get(handle).unwrap();
            assert_eq!(
                image.asset_usage,
                bevy::asset::RenderAssetUsages::RENDER_WORLD
            );
            image.data.clone().unwrap()
        };
        let expect = |seed| {
            let cover = atmosphere::bake_rain_mask(&valley(seed).houses);
            mask_image(RAIN_MASK_SIDE, &cover).data.unwrap()
        };
        app.update();
        assert_eq!(mask(&app), OPEN_SKY);

        app.insert_resource(valley(42));
        app.update();
        let home = mask(&app);
        assert_eq!(bytes(&app, &home), expect(42));
        let uploaded = app.world().resource_ref::<Assets<Image>>().last_changed();
        // Weather keeps changing; the mask does not upload again.
        for weather in [Weather::Rain, Weather::Clear, Weather::Storm] {
            let shade = Shade::from(WorldClock {
                weather,
                ..WorldClock::at(42, 0)
            });
            app.insert_resource(shade);
            app.update();
            app.update();
            assert_eq!(mask(&app), home);
            let images = app.world().resource_ref::<Assets<Image>>();
            assert_eq!(images.last_changed(), uploaded);
        }

        app.insert_resource(valley(43));
        app.update();
        let away = mask(&app);
        assert_ne!(away, home);
        assert_eq!(bytes(&app, &away), expect(43));
        assert_ne!(expect(43), expect(42));

        app.world_mut().remove_resource::<Valley>();
        app.update();
        assert_eq!(mask(&app), OPEN_SKY);
    }

    #[test]
    fn contact_attenuates_only_the_shadow_mapped_sun() {
        let shader = include_str!("masonry.wesl");
        let (before, after) = shader
            .split_once("var lit = apply_pbr_lighting(surface)")
            .unwrap();
        let (setup, guard) = before
            .split_once("@if(CONTACT_SHADOWS && DEPTH_PREPASS) {")
            .unwrap();
        assert!(setup.contains("rough = steadied(") && setup.contains("textureSampleBias("));
        assert!(!guard.contains("textureSample"));
        for term in [
            "lights.n_directional_lights > 0u",
            "surface.flags & MESH_FLAGS_SHADOW_RECEIVER_BIT",
            "surface.directional_shadow_factor > 0.0",
            "contact_shadows_settings.length > 0.0",
            "flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT",
            "dot(n, sun) > 0.0",
            "any(lights.directional_lights[0].color.rgb > vec3<f32>(0.0))",
            "if lights.n_directional_lights > 1u || (mapped && lit_side)",
            "surface.directional_shadow_factor *= touching(p, sun);",
        ] {
            assert!(guard.contains(term), "{term}");
        }
        assert!(!guard.contains("masonry.wet") && !guard.contains("distance_m"));
        assert!(!after.contains("touching("));
        assert!(after.contains("lit - view.exposure * occluded_pbr"));
        let point = Vec3::new(0.9, 0.5, 0.2);
        let light = |sun: Vec3, contact: f32, wall_vis: f32| {
            sun * contact + point - point * (1. - wall_vis)
        };
        for contact in [0., 0.5, 1.] {
            assert_eq!(light(Vec3::ZERO, contact, 1.), point);
            assert_eq!(light(Vec3::ZERO, contact, 0.), Vec3::ZERO);
        }
        assert_eq!(light(Vec3::ONE, 0., 1.), point);
        assert_eq!(light(Vec3::ONE, 1., 1.), Vec3::ONE + point);
    }

    #[test]
    fn contact_culling_preserves_even_grazing_sunlight() {
        for cosine in [-1_f32, 0., f32::EPSILON, 0.5, 1.] {
            for radiance in [0_f32, 1., 15500.] {
                for factor in [0_f32, 0.75, 1.] {
                    for mapped in [false, true] {
                        let shade = |contact| {
                            let shadow = if mapped { factor * contact } else { 1. };
                            cosine.max(0.) * radiance * shadow
                        };
                        let trace = mapped && factor > 0. && cosine > 0. && radiance > 0.;
                        assert_eq!(trace, shade(1.) != shade(0.));
                        for hit in [0., 0.37, 1.] {
                            assert_eq!(shade(hit), shade(if trace { hit } else { 1. }));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn wet_puddle_ripple_and_noir_contracts_stay_bounded_and_smooth() {
        const PUDDLE_ROUGHNESS: f32 = 0.055;
        const RIPPLE_WET_MIN: f32 = 0.25;
        const RIPPLE_STRENGTH: f32 = 0.24;

        let masonry_shader = include_str!("masonry.wesl");
        let gleam_shader = include_str!("gleam.wgsl");
        for snippet in [
            format!("const PUDDLE_ROUGHNESS = {PUDDLE_ROUGHNESS};"),
            format!("const RIPPLE_WET_MIN = {RIPPLE_WET_MIN};"),
            format!("const RIPPLE_STRENGTH = {RIPPLE_STRENGTH};"),
            "nocturne: f32,".to_owned(),
            "const NOIR_SKY_FILL".to_owned(),
            "const NOIR_GROUND_FILL".to_owned(),
        ] {
            assert!(masonry_shader.contains(&snippet), "{snippet}");
        }
        for snippet in ["const LAMP_CORE_TINT", "const LAMP_RIM_TINT", "envelope"] {
            assert!(gleam_shader.contains(snippet), "{snippet}");
        }

        let geometry = masonry_shader
            .split_once("var lit = apply_pbr_lighting")
            .unwrap()
            .0;
        assert!(!geometry.contains("diffuse_occlusion"));
        assert!(geometry.contains("surface.material.uv_transform * vec3<f32>(aligned.uv, 1.0)"));
        assert!(geometry.contains("orm_occlusion = textureSampleBias(occlusion_texture, occlusion_sampler, orm_uv, view.mip_bias).r"));
        assert!(geometry.contains("mortar = 1.0 - orm_occlusion;"));
        // Mirrored sky and lamp gleam ignore SSAO. Diffuse light keeps it.
        for term in [
            "(open * mix(orm_occlusion, 1.0, 0.75 * puddle))",
            "lamps.gleam * lamp_gain * mix(orm_occlusion, 2.2, wet_sheen)",
            "let shelter = saturate(surface.diffuse_occlusion.r);",
            "lit += body * fill * sky_light * surface.diffuse_occlusion * shadow_depth;",
            "lamp_gain * mix(1.0, shelter, 0.55)",
        ] {
            assert_eq!(masonry_shader.matches(term).count(), 1, "{term}");
        }
        assert!(geometry.contains("0.48 * mortar"));
        let (_, wet_branch) = geometry
            .split_once("if masonry.wet > 0.0 && masonry.pooling > 0.0 && level > 0.0 {")
            .unwrap();
        assert_eq!(
            wet_branch
                .split_once("albedo *=")
                .unwrap()
                .0
                .matches("wash(")
                .count(),
            2
        );
        assert!(geometry.contains("smoothstep(0.22, 0.58, mortar)"));
        let eval_puddle = |wet: f32, orm_red: f32, low_noise: f32| -> f32 {
            Basin {
                patches: low_noise,
                mid: 0.,
                micro: 0.,
                mortar: 1. - orm_red,
                gutter: 0.,
            }
            .mask(wet, 1., 1., 16.)
        };
        let eval_rough = |base_rough: f32, wet: f32, puddle: f32| -> f32 {
            let mut r = base_rough.lerp((base_rough * 0.48).max(0.18), wet);
            r = r.lerp(0.18_f32.lerp(PUDDLE_ROUGHNESS, puddle), puddle);
            r.max(PUDDLE_ROUGHNESS)
        };
        let eval_ripple_weight = |wet: f32, puddle: f32, distance_m: f32| -> f32 {
            let near = 1. - smoothstep_f32(7., 16., distance_m);
            RIPPLE_STRENGTH * near * puddle * smoothstep_f32(RIPPLE_WET_MIN, 0.85, wet)
        };

        let sample = |orm: f32, ssao: f32| {
            let pool = eval_puddle(0.6, orm, 0.32);
            (
                (
                    pool,
                    eval_rough(0.8, 0.6, pool),
                    eval_ripple_weight(0.6, pool, 2.),
                ),
                orm.min(ssao),
            )
        };
        let (shape, light) = sample(0.55, 1.);
        let (shaded, dim) = sample(0.55, 0.1);
        assert_eq!(shape, shaded);
        assert!(dim < light);
        assert_ne!(shape, sample(0.95, 0.1).0);

        // Dry stone has zero puddle and zero ripple perturbation.
        for shelter in [0.2, 0.5, 0.9] {
            assert_eq!(eval_puddle(0., shelter, 0.8), 0.);
            assert_eq!(eval_ripple_weight(0., 1., 2.), 0.);
        }
        // Monotonic dry -> rain -> storm transition and mortar-first micro-puddling.
        let mut prev_puddle = 0_f32;
        let mut prev_rough = 1_f32;
        for step in 0..=20 {
            let wet = step as f32 / 20.;
            let mortar = eval_puddle(wet, 0.3, 0.5);
            let crown = eval_puddle(wet, 0.95, 0.5);
            assert!((0. ..=1.).contains(&mortar) && (0. ..=1.).contains(&crown));
            assert!(
                mortar >= crown - 1e-6,
                "wet={wet} mortar={mortar} crown={crown}"
            );
            assert!(mortar >= prev_puddle - 1e-6);
            let rough = eval_rough(0.85, wet, mortar);
            assert!((PUDDLE_ROUGHNESS..=1.).contains(&rough));
            assert!(rough <= prev_rough + 1e-6);
            prev_puddle = mortar;
            prev_rough = rough;
        }
        // Rain/Storm produce bounded ripples near the camera and zero past fade distance.
        let rain_ripple = eval_ripple_weight(0.7, 0.9, 4.);
        let storm_ripple = eval_ripple_weight(1.0, 1.0, 4.);
        assert!(rain_ripple > 0. && storm_ripple > rain_ripple && storm_ripple <= RIPPLE_STRENGTH);
        assert_eq!(eval_ripple_weight(1.0, 1.0, 16.), 0.);

        // Noir dusk/night contrast values.
        assert_eq!(nocturne(TimeOfDay::Midday), 0.);
        assert!((0.5..1.0).contains(&nocturne(TimeOfDay::Dusk)));
        assert_eq!(nocturne(TimeOfDay::Night), 1.);
    }

    #[test]
    fn soak_skips_steady_state_frames_and_tracks_nocturne() {
        let mut app = App::new();
        app.init_resource::<Assets<Masonry>>()
            .add_systems(Update, soak);
        let stone = app
            .world_mut()
            .resource_mut::<Assets<Masonry>>()
            .add(Stuff::Cobble.material());
        let clock = WorldClock {
            time: TimeOfDay::Night,
            weather: Weather::Rain,
            ..WorldClock::at(42, 0)
        };
        app.insert_resource(Shade::from(clock));
        app.update();
        {
            let mat = app
                .world()
                .resource::<Assets<Masonry>>()
                .get(&stone)
                .unwrap();
            assert_eq!(mat.extension.wet, 0.7);
            assert_eq!(mat.extension.nocturne, 1.0);
        }
        let tick = app.world().resource_ref::<Assets<Masonry>>().last_changed();
        for _ in 0..4 {
            app.update();
            assert_eq!(
                app.world().resource_ref::<Assets<Masonry>>().last_changed(),
                tick
            );
        }
        // Newly added stone still gets soaked and nocturne-synced on the next frame.
        let second = app
            .world_mut()
            .resource_mut::<Assets<Masonry>>()
            .add(Stuff::Stone.material());
        app.update();
        let mat = app
            .world()
            .resource::<Assets<Masonry>>()
            .get(&second)
            .unwrap();
        assert_eq!((mat.extension.wet, mat.extension.nocturne), (0.7, 1.0));
    }

    #[test]
    fn weather_transition_soak_and_match_sky_allocate_zero_heap() {
        #[derive(Resource, Default)]
        struct Meter {
            before: u64,
            allocs: u64,
        }
        fn meter_start(mut meter: ResMut<Meter>) {
            meter.before = crate::heap::count();
        }
        fn meter_stop(mut meter: ResMut<Meter>) {
            meter.allocs += crate::heap::count() - meter.before;
        }

        let mut app = App::new();
        app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
            .init_asset::<Masonry>()
            .init_asset::<crate::paint::Paint>()
            .init_asset::<crate::impostor::Impostor>()
            .init_resource::<Meter>()
            .insert_resource(Shade::from(WorldClock {
                weather: Weather::Rain,
                ..WorldClock::at(42, 0)
            }))
            .edit_schedule(Update, |s| {
                s.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
            })
            .add_systems(
                Update,
                (meter_start, soak, crate::horizon::match_sky, meter_stop).chain(),
            );
        let stones: Vec<_> = {
            let mut materials = app.world_mut().resource_mut::<Assets<Masonry>>();
            [Stuff::Cobble, Stuff::Brick, Stuff::Stone]
                .map(|stuff| materials.add(stuff.material()))
                .into()
        };
        let timber = app
            .world_mut()
            .resource_mut::<Assets<crate::paint::Paint>>()
            .add(crate::paint::Paint::TIMBER);
        let cards = crate::impostor::Impostor::bake(&mut Assets::default());
        let cards = app
            .world_mut()
            .resource_mut::<Assets<crate::impostor::Impostor>>()
            .add(cards);

        // Every frame changes the wetness, the rain and the haze. The first ones
        // grow the scratch buffers and Bevy's asset event queues.
        let mut last_air = None;
        for i in 0..=64 {
            let part = i as f32 / 64.;
            if i == 4 {
                app.world_mut().resource_mut::<Meter>().allocs = 0;
            }
            {
                let mut shade = app.world_mut().resource_mut::<Shade>();
                shade.wet = part;
                shade.rain = part;
                shade.cloud = part;
            }
            app.update();
            let materials = app.world().resource::<Assets<Masonry>>();
            let mut air = None;
            for stone in &stones {
                let weathered = &materials.get(stone).unwrap().extension;
                assert_eq!((weathered.wet, weathered.rain), (part, part));
                air = Some(weathered.air);
            }
            let paints = app.world().resource::<Assets<crate::paint::Paint>>();
            assert_eq!(Some(paints.get(&timber).unwrap().air), air);
            let impostors = app.world().resource::<Assets<crate::impostor::Impostor>>();
            assert_eq!(Some(impostors.get(&cards).unwrap().air), air);
            assert_ne!(air, last_air, "frame {i}");
            last_air = air;
        }
        assert_eq!(
            app.world().resource::<Meter>().allocs,
            0,
            "a weather transition must not allocate"
        );
    }

    // Mirror world.wgsl's floor-based fract, including negative world coordinates.
    fn wash(p: Vec2) -> f32 {
        fn hash(p: Vec2) -> f32 {
            let q = Vec3::new(p.x * 0.1031, p.y * 0.1030, p.x * 0.0973);
            let q = q - q.floor();
            let q = q + q.dot(q.yzx() + 33.33);
            ((q.x + q.y) * q.z).fract()
        }
        let i = p.floor();
        let f = p - i;
        let t = f * f * (Vec2::splat(3.) - f * 2.);
        hash(i)
            .lerp(hash(i + Vec2::X), t.x)
            .lerp(hash(i + Vec2::Y).lerp(hash(i + Vec2::ONE), t.x), t.y)
    }

    fn gutter(across_m: f32, tangent: Vec3) -> f32 {
        let fall_m = 0.5 * (across_m * tangent.y).abs() / tangent.xz().length().max(1e-5);
        smoothstep_f32(0.25, 0.90, fall_m / crate::street::CROWN_CAMBER_M)
    }

    struct Basin {
        patches: f32,
        mid: f32,
        micro: f32,
        mortar: f32,
        gutter: f32,
    }

    impl Basin {
        fn mask(&self, wet: f32, pooling: f32, level: f32, distance_m: f32) -> f32 {
            if wet <= 0. || pooling <= 0. || level <= 0. {
                return 0.;
            }
            let near = if pooling > 0.9 {
                1. - smoothstep_f32(7., 16., distance_m)
            } else {
                0.
            };
            let ramp = smoothstep_f32(0., 0.55, wet);
            let mut pool = 0.;
            if near < 1. {
                let low = self.patches + 0.28 * self.mid + 0.16 * self.micro + 0.48 * self.mortar;
                let joints =
                    smoothstep_f32(0.22, 0.58, self.mortar) * smoothstep_f32(0.12, 0.65, wet);
                let basin = smoothstep_f32(0.58, 0.88, low + 0.36 * (wet - 0.65)) * ramp;
                pool = pooling * level * (1. - (1. - basin) * (1. - 0.72 * joints));
            }
            if near > 0. {
                let joint = smoothstep_f32(0.08, 0.44, self.mortar);
                let head = 0.80 * self.patches
                    + 0.20 * self.mid
                    + 0.30 * joint
                    + 0.32 * self.gutter
                    + 0.30 * wet
                    - 0.78;
                pool = pool.lerp(
                    pooling * level * ramp * smoothstep_f32(-0.07, 0.07, head),
                    near,
                );
            }
            pool
        }
    }

    #[test]
    fn cobble_fill_keeps_dry_walls_stone_and_distance_limits() {
        let shader = include_str!("masonry.wesl");
        assert!(shader.contains(&format!(
            "const CROWN_CAMBER_M = {};",
            crate::street::CROWN_CAMBER_M
        )));
        let (_, wet) = shader
            .split_once("if masonry.wet > 0.0 && masonry.pooling > 0.0 && level > 0.0 {")
            .unwrap();
        let (fill, rest) = wet.split_once("albedo *=").unwrap();
        assert!(!fill.contains("textureSample") && rest.contains("rough = steadied("));
        for term in [
            "near_cobble = select(0.0, near, masonry.pooling > 0.9)",
            "abs(in.uv.x * in.world_tangent.y)",
            "0.80 * patches + 0.20 * mid + 0.30 * joint + 0.32 * gutter + 0.30 * masonry.wet - 0.78",
            "mix(puddle, pooled, near_cobble)",
            "ring = rings(",
        ] {
            assert!(fill.contains(term), "{term}");
        }
        assert_eq!(gutter(1.34, Vec3::X), 0.);
        assert_eq!(gutter(1.34, Vec3::ZERO), 0.);
        assert_eq!(gutter(1.34, Vec3::new(0., -0.037, 1.)), 1.);
        for mortar in [0., 0.08, 0.26, 0.44, 1.] {
            for gutter in [0., 0.5, 1.] {
                let b = Basin {
                    patches: 0.29,
                    mid: 0.45,
                    micro: 0.7,
                    mortar,
                    gutter,
                };
                for d in [
                    0.,
                    7_f32.next_down(),
                    7.,
                    7_f32.next_up(),
                    11.5,
                    16_f32.next_down(),
                    16.,
                    16_f32.next_up(),
                ] {
                    let mut previous = 0.;
                    for i in 0..=40 {
                        let w = i as f32 / 40.;
                        let p = b.mask(w, 1., 1., d);
                        assert!((0.0..=1.0).contains(&p) && p >= previous - 1e-6);
                        previous = p;
                        assert_eq!(b.mask(w, 1., 0., d), 0.);
                        assert_eq!(b.mask(w, 0., 1., d), 0.);
                        let old = b.mask(w, 1., 1., 20.);
                        assert_eq!(b.mask(w, 0.5, 1., d), old * 0.5);
                        let close = b.mask(w, 1., 1., 0.);
                        let expected = old.lerp(close, 1. - smoothstep_f32(7., 16., d));
                        assert!((p - expected).abs() < 1e-6);
                    }
                    assert_eq!(b.mask(0., 1., 1., d), 0.);
                }
            }
        }
    }

    // Four-neighbor flood fill. Do not join pixels across the window edges.
    fn regions(mut wet: Vec<bool>, width: usize) -> (usize, usize) {
        let len = wet.len();
        let mut stack = Vec::new();
        let mut count = 0;
        let mut largest = 0;
        for start in 0..wet.len() {
            if !std::mem::take(&mut wet[start]) {
                continue;
            }
            count += 1;
            stack.push(start);
            let mut size = 0;
            while let Some(i) = stack.pop() {
                size += 1;
                let mut visit = |j: usize| {
                    if std::mem::take(&mut wet[j]) {
                        stack.push(j);
                    }
                };
                if !i.is_multiple_of(width) {
                    visit(i - 1);
                }
                if i % width + 1 < width {
                    visit(i + 1);
                }
                if i >= width {
                    visit(i - width);
                }
                if i + width < len {
                    visit(i + width);
                }
            }
            largest = largest.max(size);
        }
        (count, largest)
    }

    fn mortar_at(orm: &image::RgbImage, local_m: Vec2) -> f32 {
        let size = orm.width() as i32;
        let texel = local_m * (size as f32 / 1.6) - 0.5;
        let f = texel - texel.floor();
        let base = texel.floor().as_ivec2();
        let red = |x, y| {
            let p = (base + IVec2::new(x, y)).rem_euclid(IVec2::splat(size));
            orm.get_pixel(p.x as u32, p.y as u32)[0] as f32 / 255.
        };
        1. - red(0, 0)
            .lerp(red(1, 0), f.x)
            .lerp(red(0, 1).lerp(red(1, 1), f.x), f.y)
    }

    #[test]
    fn rain_connects_cobble_pools_across_road_windows() {
        const WIDTH: usize = 268;
        const HEIGHT: usize = 800;
        let orm = image::load_from_memory(SHEETS[0].bytes[2])
            .unwrap()
            .into_rgb8();
        let mesh = crate::street::crowned_road(Vec2::new(2.68, 12.), &[]);
        let pos = floats::<3>(&mesh, Mesh::ATTRIBUTE_POSITION);
        let tangents = floats::<4>(&mesh, Mesh::ATTRIBUTE_TANGENT);
        // Sample a full-height transverse row of the actual tessellated crown.
        let row = pos
            .iter()
            .position(|p| p[1] == crate::street::CROWN_CAMBER_M)
            .unwrap();
        let row = pos[..row]
            .iter()
            .rposition(|p| p[2] != pos[row][2])
            .unwrap()
            + 1;
        let mut samples = Vec::with_capacity(WIDTH * HEIGHT);
        for z in 0..HEIGHT {
            for x in 0..WIDTH {
                let local = (Vec2::new(x as f32, z as f32) + 0.5) * 0.01 - Vec2::new(1.34, 4.);
                let i = row + pos[row..].iter().position(|p| p[0] > local.x).unwrap() - 1;
                let t = (local.x - pos[i][0]) / (pos[i + 1][0] - pos[i][0]);
                let height = pos[i][1].lerp(pos[i + 1][1], t);
                let tangent = Vec4::from(tangents[i]).lerp(Vec4::from(tangents[i + 1]), t);
                samples.push((
                    local,
                    height,
                    gutter(local.x, tangent.truncate()),
                    mortar_at(&orm, local),
                ));
            }
        }
        let mut totals = [0_usize; 6];
        let offsets = [
            (0., 0.),
            (4., 2.),
            (-8., 1.),
            (1., -7.),
            (11., -4.),
            (-5., 9.),
            (15., 5.),
            (-12., -12.),
        ];
        for (x, z) in offsets {
            let mut old = Vec::with_capacity(samples.len());
            let mut new = Vec::with_capacity(samples.len());
            for &(local, height, gutter, mortar) in &samples {
                let p = local + Vec2::new(x, z);
                let b = Basin {
                    patches: wash(p * 0.43 + height * 0.31),
                    mid: wash(p * 1.9),
                    micro: wash(p * 5.2),
                    mortar,
                    gutter,
                };
                old.push(b.mask(0.7, 1., 1., 16.) > 0.5);
                new.push(b.mask(0.7, 1., 1., 7.) > 0.5);
            }
            let wet = |v: &[bool]| v.iter().filter(|&&p| p).count();
            let (before, after) = (wet(&old), wet(&new));
            let (a, largest_a) = regions(old, WIDTH);
            let (b, largest_b) = regions(new, WIDTH);
            assert!(b < a, "offset ({x}, {z}): {a} -> {b}");
            for (sum, value) in totals
                .iter_mut()
                .zip([a, b, before, after, largest_a, largest_b])
            {
                *sum += value;
            }
        }
        let [a, b, before, after, largest_a, largest_b] = totals;
        println!("regions {a} -> {b}, wet {before} -> {after}, largest {largest_a} -> {largest_b}");
        assert!(b * 2 < a);
        assert!(before.abs_diff(after) < samples.len() * offsets.len() / 20);
        assert!(largest_b as f64 / after as f64 > largest_a as f64 / before as f64);
    }

    fn lamp_streak(view: Vec3, n: Vec3, near_cobble: f32, puddle: f32, rough: f32) -> Vec4 {
        if near_cobble <= 0. || puddle <= 0. || rough >= 0.38 {
            return Vec4::W;
        }
        let projected = view - n * n.dot(view);
        let oblique = smoothstep_f32(0.015, 0.15, projected.length_squared());
        let stretch =
            1. + 0.60 * puddle * near_cobble * oblique * (1. - smoothstep_f32(0.18, 0.38, rough));
        projected.normalize_or_zero().extend(stretch)
    }

    fn streak_ratio(alpha: f32, nh: f32, th: f32, stretch: f32) -> f32 {
        let rho = alpha / (alpha * stretch).min(1.);
        let sin2 = 1. - nh * nh;
        let axial = (alpha * nh).powi(2);
        let q = sin2 + axial;
        let denom = (q - (1. - rho * rho) * th * th).max(axial + rho * rho * sin2);
        rho * (q / denom.max(1e-8)).powi(2)
    }

    #[test]
    fn streak_redistributes_bounded_ggx_energy() {
        use std::f32::consts::{FRAC_PI_2, TAU};
        let stone = include_str!("masonry.wesl");
        let gleam = include_str!("gleam.wgsl");
        assert!(stone.contains("if near_cobble > 0.0 && puddle > 0.0 && rough < 0.38"));
        assert!(stone.contains("0.60 * puddle * near_cobble * oblique"));
        assert!(
            gleam
                .contains("gleam *= streak_ratio(alpha, nh, dot(streak.along, h), streak.stretch)")
        );
        assert!(
            gleam
                .split_once("fn lamplight(")
                .unwrap()
                .1
                .contains("NO_STREAK,")
        );
        let v = (Vec3::X + Vec3::Y).normalize();
        for (view, near, p, rough) in [
            (Vec3::Y, 1., 1., 0.055),
            (v, 0., 1., 0.055),
            (v, 1., 0., 0.055),
            (v, 1., 1., 0.38),
        ] {
            assert_eq!(lamp_streak(view, Vec3::Y, near, p, rough).w, 1.);
        }
        // Integrate D * cos(theta) over slope space scaled by isotropic alpha.
        // r = tan(theta) gives radial density sin(2 theta), uniform azimuth.
        const STEPS: usize = 128;
        for alpha in [0.012_f32, 0.031, 0.14, 0.8, 1.] {
            for stretch in [1., 1.3, 1.6] {
                let rho = alpha / (alpha * stretch).min(1.);
                assert_eq!(streak_ratio(alpha, 1., 0., stretch), rho);
                assert!(streak_ratio(alpha, 0., 1., stretch) <= 4.09601);
                let mut energy = 0_f64;
                for i in 0..STEPS {
                    let theta = (i as f32 + 0.5) * FRAC_PI_2 / STEPS as f32;
                    let slope = alpha * theta.tan();
                    let nh = (1. + slope * slope).sqrt().recip();
                    for j in 0..STEPS {
                        let phi = (j as f32 + 0.5) * TAU / STEPS as f32;
                        let ratio = streak_ratio(alpha, nh, slope * nh * phi.cos(), stretch);
                        assert!((rho - 1e-6..=rho.powi(-3) + 1e-5).contains(&ratio));
                        if stretch == 1. {
                            assert_eq!(ratio, 1.);
                        }
                        energy += f64::from(ratio * (2. * theta).sin());
                    }
                }
                energy *= std::f64::consts::FRAC_PI_2 / (STEPS * STEPS) as f64;
                println!("alpha {alpha}, stretch {stretch}, projected energy {energy:.7}");
                assert!((energy - 1.).abs() < 0.001);
            }
        }
    }

    #[test]
    fn amber_streak_lengthens_without_widening_the_pool() {
        let lamp = TestLamp {
            pos: Vec3::Y * 2.66,
            color: Vec3::new(1., 0.393, 0.073) * (4300. / (4. * std::f32::consts::PI)),
            range_m: 9.5,
        };
        let blockers = WallBlockers::default();
        let eye = Vec3::new(3., 1.5, 0.);
        let mirror_x = 3. * 2.66 / (2.66 + 1.5);
        let profile = |axis: Vec3| {
            let mut values = Vec::new();
            for step in -2500..=2500 {
                let point = Vec3::X * mirror_x + axis * (step as f32 * 0.0001);
                let view = (eye - point).normalize();
                let eval = |streak| {
                    eval_occluded_lamplight(
                        &lamp,
                        &TestSurface {
                            point,
                            face: Vec3::Y,
                            normal: Vec3::Y,
                            view,
                            f0: Vec3::splat(0.02),
                            roughness: 0.012,
                            streak,
                        },
                        &blockers,
                        true,
                    )
                };
                let original = eval(Vec4::W);
                let dry = eval(lamp_streak(view, Vec3::Y, 0., 0., 0.055));
                assert_eq!(dry, original);
                let wet = eval(lamp_streak(view, Vec3::Y, 1., 1., 0.055));
                assert_eq!(original.0, wet.0);
                values.push([original.1.x, wet.1.x]);
            }
            let measure = |k: usize| {
                let peak = values.iter().map(|v| v[k]).fold(0_f32, f32::max);
                let width_m = values.iter().filter(|v| v[k] >= 0.5 * peak).count() as f32 * 0.0001;
                (width_m, peak)
            };
            [measure(0), measure(1)]
        };
        let [(length, peak), (longer, softer)] = profile(Vec3::X);
        let [(width, _), (cross, _)] = profile(Vec3::Z);
        println!(
            "length {length:.4} -> {longer:.4} m, cross {width:.4} -> {cross:.4} m, peak {peak:.5} -> {softer:.5}"
        );
        assert!((1.59..1.62).contains(&(longer / length)));
        assert!((cross - width).abs() <= 0.0002);
        assert!((0.62..0.63).contains(&(softer / peak)));
    }

    struct TestLamp {
        pos: Vec3,
        color: Vec3,
        range_m: f32,
    }

    struct TestSurface {
        point: Vec3,
        face: Vec3,
        normal: Vec3,
        view: Vec3,
        f0: Vec3,
        roughness: f32,
        streak: Vec4,
    }

    fn single_blocker(xz: Vec4, y: Vec4) -> WallBlockers {
        let mut blockers = WallBlockers {
            count: 1,
            ..Default::default()
        };
        blockers.xz[0] = xz;
        blockers.y[0] = y;
        blockers
    }

    /// Evaluates one gaslamp's post-grade diffuse pool and wet-cobble GGX gleam
    /// with wall-blocker visibility applied, mirroring `gleam.wgsl::lamp_eval`.
    fn eval_occluded_lamplight(
        lamp: &TestLamp,
        surface: &TestSurface,
        blockers: &WallBlockers,
        cull: bool,
    ) -> (Vec3, Vec3) {
        const LAMP_GLASS_M: f32 = 0.14;
        const LAMP_CORE_D2_M2: f32 = 1.35;
        const LAMP_POOL_GAIN: f32 = 0.009;
        const LAMP_CORE_TINT: Vec3 = Vec3::new(1.06, 0.98, 0.86);
        const LAMP_RIM_TINT: Vec3 = Vec3::new(1.14, 0.76, 0.42);

        let delta = lamp.pos - surface.point;
        let d2 = delta.length_squared().max(0.001);
        let inv_range_sq = 1. / (lamp.range_m * lamp.range_m);
        if cull && (d2 * inv_range_sq >= 1. || lamp.color == Vec3::ZERO) {
            return (Vec3::ZERO, Vec3::ZERO);
        }
        let vis = lamp_wall_visibility(surface.point, surface.face, lamp.pos, blockers);
        if vis <= 0.001 {
            return (Vec3::ZERO, Vec3::ZERO);
        }
        let inv_d = d2.sqrt().recip();
        let l = delta * inv_d;
        let slope = surface.normal.dot(l);
        if cull && 0.22 + 0.78 * slope <= 0. {
            return (Vec3::ZERO, Vec3::ZERO);
        }
        let falloff = (1. - d2 * inv_range_sq).max(0.);
        let facing = surface.normal.dot(surface.view).max(0.02);
        let warmth = LAMP_RIM_TINT.lerp(LAMP_CORE_TINT, smoothstep_f32(0., 0.65, falloff));
        let glow = lamp.color
            * warmth
            * (LAMP_POOL_GAIN * vis * falloff * falloff / (LAMP_CORE_D2_M2 + d2));
        let pool = glow * (0.22 + 0.78 * slope).max(0.);
        let mut gleam = Vec3::ZERO;
        if slope > 0. {
            let h = (l + surface.view).normalize_or(surface.normal);
            let alpha = (surface.roughness + 0.45 * LAMP_GLASS_M * inv_d).clamp(0.001, 1.);
            let a2 = alpha * alpha;
            let n_dot_h = surface.normal.dot(h).clamp(0., 1.);
            let denom = 1. - n_dot_h * n_dot_h + (alpha * n_dot_h).powi(2);
            let d_ggx = a2 / (std::f32::consts::PI * denom * denom);
            let gv = slope * (facing * (facing - facing * a2) + a2).sqrt();
            let gl = facing * (slope * (slope - slope * a2) + a2).sqrt();
            let v_smith = 0.5 / (gv + gl).max(1e-6);
            let v_dot_h = surface.view.dot(h).clamp(0., 1.);
            let f_schlick = surface.f0 + (Vec3::ONE - surface.f0) * (1. - v_dot_h).powi(5);
            gleam = glow * std::f32::consts::PI * slope * d_ggx * v_smith * f_schlick;
            if surface.streak.w > 1. {
                gleam *= streak_ratio(
                    alpha,
                    n_dot_h,
                    surface.streak.truncate().dot(h),
                    surface.streak.w,
                );
            }
            // Single-light fixture, so the aggregate shoulder applies here.
            let peak = gleam.max_element();
            if peak > 4.5 {
                let excess = peak - 4.5;
                gleam = gleam / peak * (4.5 + 3. * (excess / (3. + excess)));
            }
        }
        (pool, gleam)
    }

    #[test]
    fn lamp_bounds_preserve_wrapped_pool_and_ggx_at_the_rim() {
        let range = 9.5_f32;
        let edge = -0.22_f32 / 0.78;
        let dark = (Vec3::ZERO, Vec3::ZERO);
        let sample = |distance, slope: f32, color| {
            let lamp = TestLamp {
                pos: Vec3::Y * distance,
                color,
                range_m: range,
            };
            let surface = TestSurface {
                point: Vec3::ZERO,
                face: Vec3::Y,
                normal: Vec3::new((1. - slope * slope).sqrt(), slope, 0.),
                view: Vec3::new(0.6, 0.8, 0.),
                f0: Vec3::splat(0.02),
                roughness: 0.12,
                streak: Vec4::W,
            };
            let eval =
                |cull| eval_occluded_lamplight(&lamp, &surface, &WallBlockers::default(), cull);
            let result = eval(true);
            assert_eq!(result, eval(false), "distance={distance}, slope={slope}");
            result
        };
        for d in [
            0.,
            0.01,
            1.,
            range.next_down(),
            range,
            range.next_up(),
            100.,
        ] {
            for slope in [
                -1.,
                edge.next_down(),
                edge,
                edge.next_up(),
                -0.1,
                0.,
                0.7,
                1.,
            ] {
                let light = sample(d, slope, Vec3::ONE);
                if d >= range {
                    assert_eq!(light, dark);
                }
                assert_eq!(sample(d, slope, Vec3::ZERO), dark);
            }
        }
        assert_eq!(sample(1., edge.next_down(), Vec3::ONE), dark);
        let (wrap, glint) = sample(1., edge.next_up(), Vec3::ONE);
        assert!(wrap.x > 0. && wrap.x < 1e-8 && glint == Vec3::ZERO);
        let (pool, gleam) = sample(range.next_down(), 1., Vec3::ONE);
        assert!(pool.x > 0. && gleam.x > 0. && (pool + gleam).max_element() < 1e-12);
    }

    #[test]
    fn lamp_guards_precede_wall_tests_and_highlight_math() {
        let stone = include_str!("masonry.wesl");
        let gleam = include_str!("gleam.wgsl");
        assert!(gleam.contains(
            "d2 * lamp_color_inv_sq.w < 1.0 && any(lamp_color_inv_sq.rgb != vec3<f32>(0.0))"
        ));
        for (shader, work) in [
            (stone, "let vis = lamp_wall_visibility("),
            (gleam, "let contrib = lamp_eval("),
        ] {
            let (before, after) = shader
                .split_once("if !lamp_in_range(d2, lamp.color_inverse_square_range)")
                .unwrap();
            assert!(before.contains("let d2 = max(dot(delta, delta), 0.001);"));
            assert!(after.split_once(work).unwrap().0.contains("continue;"));
        }
        let (angle, shading) = gleam.split_once("if pool_weight <= 0.0").unwrap();
        assert!(angle.contains("let pool_weight = 0.22 + 0.78 * slope;"));
        assert!(
            shading
                .split_once("let falloff =")
                .unwrap()
                .0
                .contains("return Lamplight(")
        );
        assert!(shading.contains("let pool = glow * pool_weight;"));
        assert!(shading.contains("if slope > 0.0"));
    }

    fn cobble_phase(metres: f32, period_m: f32) -> f32 {
        (metres / period_m).rem_euclid(1.)
    }

    fn phase_gap(a: f32, b: f32) -> f32 {
        let diff = (a - b).abs();
        diff.min(1. - diff)
    }

    #[test]
    fn cobble_courses_align_across_all_four_road_plaza_seams() {
        let inner_h = 2.24_f32;
        let outer_h = 2.40_f32;
        let eps = 0.004_f32;

        // Check multiple plaza/road offsets, including shifted 3x3 (±6 m) and 4x4 (±12 m) layouts.
        for (plaza_c, road_shift) in [
            (Vec2::new(64., 64.), Vec2::ZERO),
            (Vec2::new(58., 70.), Vec2::new(6., -6.)),
            (Vec2::new(52., 76.), Vec2::new(12., -12.)),
        ] {
            let plaza = Vec4::new(plaza_c.x, plaza_c.y, inner_h, outer_h);
            let ew_tangent = Vec4::new(0., 0., 1., -1.);
            let ns_tangent = Vec4::new(1., 0., 0., 1.);
            let plaza_slab_tangent = Vec4::new(1., 0., 0., 1.);

            // East (+X) and West (-X) road-to-plaza outer seams across the carriageway width.
            for side in [-1_f32, 1.] {
                for across in [-1.5_f32, -1.0, -0.5, 0., 0.5, 1.0, 1.5] {
                    let inside_xz = plaza_c + Vec2::new(side * (outer_h - eps), across);
                    let outside_xz = plaza_c + Vec2::new(side * (outer_h + eps), across);
                    let r_in = (inside_xz - plaza_c).length();
                    let r_out = (outside_xz - plaza_c).length();
                    let raw_plaza_uv = inside_xz - plaza_c;
                    let raw_road_uv = Vec2::new(
                        outside_xz.y - plaza_c.y,
                        outside_xz.x - (plaza_c.x + road_shift.x),
                    );
                    let (plaza_uv, plaza_t) =
                        align_cobble_uv(inside_xz, raw_plaza_uv, plaza_slab_tangent, plaza);
                    let (road_uv, road_t) =
                        align_cobble_uv(outside_xz, raw_road_uv, ew_tangent, plaza);

                    assert!(
                        ((road_uv.y - plaza_uv.y) - (r_out - r_in)).abs() < 1e-4,
                        "E-W course V step side={side} across={across}: {road_uv} vs {plaza_uv}"
                    );
                    assert!(
                        (road_t - plaza_t).length() < 2e-3,
                        "E-W tangent basis jump side={side} across={across}: {road_t} vs {plaza_t}"
                    );
                    let du = (road_uv.x - plaza_uv.x).abs();
                    assert!(
                        du < 2e-2,
                        "E-W across U jump side={side} across={across}: {road_uv} vs {plaza_uv}"
                    );
                    if across == 0. {
                        let seam_v = 0.5 * (plaza_uv.y + road_uv.y);
                        assert!(
                            phase_gap(cobble_phase(seam_v, COBBLE_COURSE_M), 0.) < 1e-4,
                            "E-W seam course phase off-grid: {seam_v}"
                        );
                        assert!(
                            phase_gap(cobble_phase(seam_v, COBBLE_TILE_M), 0.5) < 1e-4,
                            "E-W seam tile phase off-grid: {seam_v}"
                        );
                    }
                }
            }

            // South (+Z) and North (-Z) road-to-plaza outer seams across the carriageway width.
            for side in [-1_f32, 1.] {
                for across in [-1.5_f32, -1.0, -0.5, 0., 0.5, 1.0, 1.5] {
                    let inside_xz = plaza_c + Vec2::new(across, side * (outer_h - eps));
                    let outside_xz = plaza_c + Vec2::new(across, side * (outer_h + eps));
                    let r_in = (inside_xz - plaza_c).length();
                    let r_out = (outside_xz - plaza_c).length();
                    let raw_plaza_uv = inside_xz - plaza_c;
                    let raw_road_uv = Vec2::new(
                        outside_xz.x - plaza_c.x,
                        outside_xz.y - (plaza_c.y + road_shift.y),
                    );
                    let (plaza_uv, plaza_t) =
                        align_cobble_uv(inside_xz, raw_plaza_uv, plaza_slab_tangent, plaza);
                    let (road_uv, road_t) =
                        align_cobble_uv(outside_xz, raw_road_uv, ns_tangent, plaza);

                    assert!(
                        ((road_uv.y - plaza_uv.y) - (r_out - r_in)).abs() < 1e-4,
                        "N-S course V step side={side} across={across}: {road_uv} vs {plaza_uv}"
                    );
                    assert!(
                        (road_t - plaza_t).length() < 2e-3,
                        "N-S tangent basis jump side={side} across={across}: {road_t} vs {plaza_t}"
                    );
                    let du = (road_uv.x - plaza_uv.x).abs();
                    assert!(
                        du < 2e-2,
                        "N-S across U jump side={side} across={across}: {road_uv} vs {plaza_uv}"
                    );
                    if across == 0. {
                        let seam_v = 0.5 * (plaza_uv.y + road_uv.y);
                        assert!(phase_gap(cobble_phase(seam_v, COBBLE_COURSE_M), 0.) < 1e-4);
                    }
                }
            }

            // Road apron eases monotonically from curved plaza courses into straight road courses
            // over COBBLE_ROAD_TRANSITION_M without UV folds or inversions on all four approaches.
            for (ew, side) in [(true, 1_f32), (true, -1.), (false, 1.), (false, -1.)] {
                let road_t = if ew { ew_tangent } else { ns_tangent };
                for across in [-1.5_f32, -1.0, 0., 1.0, 1.5] {
                    let mut prev_v = 0_f32;
                    for step in 0..=24 {
                        let along = outer_h + 0.01 + COBBLE_ROAD_TRANSITION_M * step as f32 / 20.;
                        let xz = if ew {
                            plaza_c + Vec2::new(side * along, across)
                        } else {
                            plaza_c + Vec2::new(across, side * along)
                        };
                        let (uv, t) = align_cobble_uv(xz, Vec2::ZERO, road_t, plaza);
                        assert!(t.truncate().length() > 0.999 && t.w == -1.);
                        if step > 0 {
                            assert!(
                                uv.y > prev_v + 0.05,
                                "non-monotonic road apron V ew={ew} side={side} across={across} step={step}: {prev_v} -> {}",
                                uv.y
                            );
                        }
                        if along >= outer_h + COBBLE_ROAD_TRANSITION_M {
                            assert!((uv.y - along).abs() < 1e-4);
                        }
                        prev_v = uv.y;
                    }
                }
            }

            // Parallel roads (12 m offset from plaza) must NOT flip across rel == 0.
            let par_ns_neg = plaza_c + Vec2::new(12., -eps);
            let par_ns_pos = plaza_c + Vec2::new(12., eps);
            let (uv_a, t_a) = align_cobble_uv(par_ns_neg, Vec2::ZERO, ns_tangent, plaza);
            let (uv_b, t_b) = align_cobble_uv(par_ns_pos, Vec2::ZERO, ns_tangent, plaza);
            assert!((uv_b.y - uv_a.y - 2. * eps).abs() < 1e-4);
            assert_eq!(t_a, t_b);

            let par_ew_neg = plaza_c + Vec2::new(-eps, 12.);
            let par_ew_pos = plaza_c + Vec2::new(eps, 12.);
            let (uv_c, t_c) = align_cobble_uv(par_ew_neg, Vec2::ZERO, ew_tangent, plaza);
            let (uv_d, t_d) = align_cobble_uv(par_ew_pos, Vec2::ZERO, ew_tangent, plaza);
            assert!((uv_d.y - uv_c.y - 2. * eps).abs() < 1e-4);
            assert_eq!(t_c, t_d);
        }

        // Verify real generated settlement (seed 42) aligns every road entering its plaza.
        let bundle = elnath_worldgen::generate(RegionId {
            seed: 42,
            x: 0,
            z: 0,
        })
        .unwrap();
        let plaza_paving = bundle
            .region
            .settlement
            .plaza
            .as_ref()
            .expect("seed 42 has plaza");
        let plaza_c = Vec3::from_array(plaza_paving.centre.metres()).xz();
        let outer = plaza_paving.size_xz_mm[0] as f32 / 2000.;
        let inner = outer - crate::street::CURB_WIDTH_M;
        let plaza = Vec4::new(plaza_c.x, plaza_c.y, inner, outer);
        for road in &bundle.region.settlement.roads {
            let [w, d] = road.size_xz_mm.map(|mm| mm as f32 / 1000.);
            let road_c = Vec3::from_array(road.centre.metres()).xz();
            let turned = w > d;
            let enters = if turned {
                (road_c.y - plaza_c.y).abs() < outer
            } else {
                (road_c.x - plaza_c.x).abs() < outer
            };
            if !enters {
                continue;
            }
            let road_t = if turned {
                Vec4::new(0., 0., 1., -1.)
            } else {
                Vec4::new(1., 0., 0., 1.)
            };
            for side in [-1_f32, 1.] {
                for across in [-1.0_f32, 0., 1.0] {
                    let offset = if turned {
                        Vec2::new(side * (outer + eps), across)
                    } else {
                        Vec2::new(across, side * (outer + eps))
                    };
                    let (uv, _) = align_cobble_uv(plaza_c + offset, Vec2::ZERO, road_t, plaza);
                    let expected_r = offset.length();
                    assert!(
                        (uv.y - expected_r).abs() < 1e-3,
                        "{uv} vs expected radius {expected_r}"
                    );
                }
            }
        }
    }

    #[test]
    fn cobble_inner_plaza_seam_aligns_actual_generated_ring_and_border_vertices() {
        let bundle = elnath_worldgen::generate(RegionId {
            seed: 42,
            x: 0,
            z: 0,
        })
        .unwrap();
        let valley = Valley::new(&bundle.region);
        let centre = Vec3::from_array(bundle.region.settlement.centre.metres());

        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<crate::paint::Paint>>()
            .init_resource::<Assets<Masonry>>()
            .init_resource::<Assets<crate::fade::Pane>>();
        let paper = app
            .world_mut()
            .resource_mut::<Assets<crate::fade::Pane>>()
            .add(crate::fade::pane(default()));
        app.world_mut()
            .run_system_once(
                move |mut commands: Commands,
                      mut meshes: ResMut<Assets<Mesh>>,
                      mut paint: ResMut<Assets<crate::paint::Paint>>,
                      mut masonry: ResMut<Assets<Masonry>>| {
                    crate::scenery::spawn(
                        &mut commands,
                        &mut meshes,
                        (&mut paint, &mut masonry),
                        &valley,
                        centre,
                        &bundle.region,
                        &paper,
                    );
                },
            )
            .unwrap();

        // Extract the actual spawned plaza ring inlay and plaza border slab meshes.
        let mut ring_data = None;
        let mut border_data = None;
        let plaza = {
            let world = app.world_mut();
            let mut query =
                world.query_filtered::<(&Transform, &Mesh3d, &MeshMaterial3d<Masonry>), With<RegionVisual>>();
            let detected = detect_plaza(
                world.resource::<Assets<Masonry>>(),
                world.resource::<Assets<Mesh>>(),
                &query.query(world),
            );
            let materials = world.resource::<Assets<Masonry>>();
            let meshes = world.resource::<Assets<Mesh>>();
            for (tf, mesh_h, mat_h) in query.iter(world) {
                let Some(mat) = materials.get(&mat_h.0) else {
                    continue;
                };
                if mat.extension.pooling <= 0.9 {
                    continue;
                }
                let Some(mesh) = meshes.get(&mesh_h.0) else {
                    continue;
                };
                let pts = floats::<3>(mesh, Mesh::ATTRIBUTE_POSITION);
                let (mut min_x, mut max_x) = (f32::INFINITY, f32::NEG_INFINITY);
                let (mut min_z, mut max_z) = (f32::INFINITY, f32::NEG_INFINITY);
                for &[x, _, z] in &pts {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_z = min_z.min(z);
                    max_z = max_z.max(z);
                }
                let size_x = (max_x - min_x) * tf.scale.x.abs();
                let size_z = (max_z - min_z) * tf.scale.z.abs();
                if size_x > 1. && size_z > 1. && (size_x - size_z).abs() < 0.05 {
                    let uvs = floats::<2>(mesh, Mesh::ATTRIBUTE_UV_0);
                    let tans = floats::<4>(mesh, Mesh::ATTRIBUTE_TANGENT);
                    let indices: Vec<usize> = mesh
                        .indices()
                        .map(|idx| idx.iter().collect())
                        .unwrap_or_default();
                    if pts.len() <= 8 {
                        border_data = Some((*tf, pts, uvs, tans));
                    } else {
                        ring_data = Some((*tf, pts, uvs, tans, indices));
                    }
                }
            }
            detected
        };

        let plaza_c = plaza.xy();
        let outer_h = plaza.w;
        assert!(
            (outer_h - 2.40).abs() < 1e-3,
            "unexpected outer_h={outer_h}"
        );

        let (ring_tf, ring_pts, ring_uvs, ring_tans, ring_indices) =
            ring_data.expect("spawned plaza ring inlay mesh");
        let inner_h = ring_pts.iter().fold(0_f32, |h, p| h.max(p[0].abs())) * ring_tf.scale.x;
        assert!(
            (inner_h - 2.24).abs() < 1e-3,
            "unexpected inner_h={inner_h}"
        );
        let (_, _, _, border_tans) = border_data.expect("spawned plaza outer border slab mesh");
        let border_slab_t = Vec4::from(border_tans[0]);
        assert!(border_slab_t.w > 0.);

        // 1. Evaluate EVERY rendered boundary vertex of `scenery::rings` (referenced by
        //    `ring_indices`) around all 4 edges and all 4 corners against the adjacent outer
        //    border fragment `eps` outside.
        let mut referenced = vec![false; ring_pts.len()];
        for &idx in &ring_indices {
            referenced[idx] = true;
        }
        let eps = 0.004_f32;
        let mut checked_boundary = 0usize;
        let mut saw_corner = [false; 4];
        for (vi, ((&pt, &uv), &tan)) in ring_pts.iter().zip(&ring_uvs).zip(&ring_tans).enumerate() {
            if !referenced[vi] {
                continue;
            }
            let world_xz = ring_tf.translation.xz() + Vec2::new(pt[0], pt[2]);
            let rel = world_xz - plaza_c;
            let abs_rel = rel.abs();
            let max_rel = abs_rel.x.max(abs_rel.y);
            if (max_rel - inner_h).abs() > 1e-3 {
                continue;
            }
            checked_boundary += 1;
            if (abs_rel.x - inner_h).abs() < 1e-3 && (abs_rel.y - inner_h).abs() < 1e-3 {
                let idx = usize::from(rel.x > 0.) + 2 * usize::from(rel.y > 0.);
                saw_corner[idx] = true;
            }

            let ring_uv_in = Vec2::from(uv);
            let ring_t_in = Vec4::from(tan);
            let (ring_uv, ring_t) = align_cobble_uv(world_xz, ring_uv_in, ring_t_in, plaza);

            // Step outward onto the border slab along the radial direction so the sample
            // lies strictly outside inner_h + COBBLE_SEAM_EPS_M and inside outer_h.
            let outward = rel.normalize();
            let border_xz = world_xz + outward * eps;
            let (border_uv, border_t) =
                align_cobble_uv(border_xz, border_xz - plaza_c, border_slab_t, plaza);

            let expected_dv = (border_xz - plaza_c).length() - rel.length();
            assert!(
                ((border_uv.y - ring_uv.y) - expected_dv).abs() < 1e-4,
                "inner seam V jump at rel={rel}: ring={} border={} expected_dv={expected_dv}",
                ring_uv.y,
                border_uv.y
            );
            assert!(
                (border_t - ring_t).length() < 1e-3,
                "inner seam tangent jump at rel={rel}: ring={ring_t} border={border_t}"
            );
            // Full-perimeter U tile-phase continuity with zero exclusions (including r = 2.40 m).
            let gap = phase_gap(
                cobble_phase(border_uv.x, COBBLE_TILE_M),
                cobble_phase(ring_uv.x, COBBLE_TILE_M),
            );
            assert!(
                gap < 1e-4,
                "inner seam U tile phase jump at rel={rel}: ring={} border={} gap={gap}",
                ring_uv.x,
                border_uv.x
            );
        }
        assert!(
            checked_boundary >= 96,
            "expected full perimeter ring vertices, saw {checked_boundary}"
        );
        assert!(
            saw_corner.into_iter().all(|seen| seen),
            "all four plaza corners must be evaluated: {saw_corner:?}"
        );

        // 2. Explicitly sample actual generated ring triangles at cardinal, r = 2.40 m
        //    transition (`(±2.24, r240_offset)`), `(±2.24, ±0.80)` m, `(±2.24, ±1.0)` m,
        //    transposed `(0.80, 2.24)`, `(-0.80, -2.24)`, `(1.0, 2.24)`, `(-1.0, -2.24)` m,
        //    and all four corner points — passing both ring and border fragments through
        //    `align_cobble_uv` (matching `masonry.wesl::fragment`) and verifying exact U/V
        //    phase and tangent continuity.
        let sample_ring_mesh = |target_rel: Vec2| -> (Vec2, Vec4) {
            for tri in ring_indices.as_chunks::<3>().0 {
                let p = tri.map(|i| Vec2::new(ring_pts[i][0], ring_pts[i][2]));
                let v0 = p[1] - p[0];
                let v1 = p[2] - p[0];
                let v2 = target_rel - p[0];
                let denom = v0.perp_dot(v1);
                if denom.abs() < 1e-8 {
                    continue;
                }
                let w1 = v2.perp_dot(v1) / denom;
                let w2 = v0.perp_dot(v2) / denom;
                let w0 = 1. - w1 - w2;
                if w0 >= -1e-4 && w1 >= -1e-4 && w2 >= -1e-4 {
                    let uv = Vec2::from(ring_uvs[tri[0]]) * w0
                        + Vec2::from(ring_uvs[tri[1]]) * w1
                        + Vec2::from(ring_uvs[tri[2]]) * w2;
                    let t_xyz = (Vec4::from(ring_tans[tri[0]]).truncate() * w0
                        + Vec4::from(ring_tans[tri[1]]).truncate() * w1
                        + Vec4::from(ring_tans[tri[2]]).truncate() * w2)
                        .normalize();
                    return (uv, t_xyz.extend(ring_tans[tri[0]][3]));
                }
            }
            panic!("point {target_rel} not covered by generated ring mesh");
        };

        let r240_offset = (2.4_f32 * 2.4 - 2.24 * 2.24).sqrt();
        for rel in [
            Vec2::new(2.24, 0.0),
            Vec2::new(-2.24, 0.0),
            Vec2::new(0.0, 2.24),
            Vec2::new(0.0, -2.24),
            Vec2::new(2.24, 0.80),
            Vec2::new(2.24, -0.80),
            Vec2::new(-2.24, 0.80),
            Vec2::new(-2.24, -0.80),
            Vec2::new(0.80, 2.24),
            Vec2::new(-0.80, -2.24),
            Vec2::new(2.24, r240_offset),
            Vec2::new(-2.24, r240_offset),
            Vec2::new(2.24, 1.0),
            Vec2::new(2.24, -1.0),
            Vec2::new(-2.24, 1.0),
            Vec2::new(-2.24, -1.0),
            Vec2::new(1.0, 2.24),
            Vec2::new(-1.0, -2.24),
            Vec2::new(2.24, 2.24),
            Vec2::new(-2.24, 2.24),
            Vec2::new(-2.24, -2.24),
            Vec2::new(2.24, -2.24),
        ] {
            let (raw_ring_uv, raw_ring_t) = sample_ring_mesh(rel);
            let (ring_uv, ring_t) = align_cobble_uv(plaza_c + rel, raw_ring_uv, raw_ring_t, plaza);
            let expected_r = rel.length();
            assert!(
                (ring_uv.y - expected_r).abs() < 1e-4,
                "ring V at {rel} should match radius {expected_r}, got {}",
                ring_uv.y
            );
            // Radial outward crossing across the inner seam: exact U-phase and radius match.
            let border_rel = rel + rel.normalize() * eps;
            let (border_uv, border_t) =
                align_cobble_uv(plaza_c + border_rel, border_rel, border_slab_t, plaza);
            let expected_dv = border_rel.length() - expected_r;
            assert!(
                ((border_uv.y - ring_uv.y) - expected_dv).abs() < 1e-4,
                "off-centre inner seam V discontinuity at {rel}: ring={} border={}",
                ring_uv.y,
                border_uv.y
            );
            assert!(
                phase_gap(
                    cobble_phase(border_uv.x, COBBLE_TILE_M),
                    cobble_phase(ring_uv.x, COBBLE_TILE_M),
                ) < 1e-4,
                "off-centre inner seam U phase jump at {rel}: ring={} border={}",
                ring_uv.x,
                border_uv.x
            );
            assert!(
                (border_t - ring_t).length() < 1e-3,
                "off-centre inner seam tangent jump at {rel}: ring={ring_t} border={border_t}"
            );

            // Orthogonal edge-normal crossing on non-corner edge points (e.g. `(±2.24, ±0.80)`).
            if (rel.x.abs() - rel.y.abs()).abs() > 1e-3 {
                let edge_n = if rel.x.abs() > rel.y.abs() {
                    Vec2::new(rel.x.signum(), 0.)
                } else {
                    Vec2::new(0., rel.y.signum())
                };
                let orth_rel = rel + edge_n * eps;
                let (orth_uv, orth_t) =
                    align_cobble_uv(plaza_c + orth_rel, orth_rel, border_slab_t, plaza);
                let orth_dv = orth_rel.length() - expected_r;
                assert!(
                    ((orth_uv.y - ring_uv.y) - orth_dv).abs() < 1e-4,
                    "edge-normal V discontinuity at {rel}: ring={} border={}",
                    ring_uv.y,
                    orth_uv.y
                );
                assert!(
                    phase_gap(
                        cobble_phase(orth_uv.x, COBBLE_TILE_M),
                        cobble_phase(ring_uv.x, COBBLE_TILE_M),
                    ) < 2e-3,
                    "edge-normal U phase jump at {rel}: ring={} border={}",
                    ring_uv.x,
                    orth_uv.x
                );
                assert!(
                    (orth_t - ring_t).length() < 3e-3,
                    "edge-normal tangent jump at {rel}: ring={ring_t} border={orth_t}"
                );
            }
        }
    }

    #[test]
    fn gaslamp_wall_blockers_eliminate_bleed_behind_walls_and_preserve_street_pools() {
        // Synthetic building AABB: 6 m wide (x in [-3, 3]), 5 m deep (z in [-2.5, 2.5]), 4.5 m tall.
        let blockers = single_blocker(
            Vec4::new(-3., -2.5, 3., 2.5),
            Vec4::new(-WALL_FOOTING_M, 4.5, 0., 0.),
        );

        let lamp = TestLamp {
            pos: Vec3::new(0., 2.66, 3.5),
            color: Vec3::new(4300., 2838., 1290.),
            range_m: 9.5,
        };
        let f0 = Vec3::splat(0.02);
        let wet_rough = 0.08 * 0.08;

        // 1. Unoccluded street-side wet cobbles: full illumination and specular gleam.
        let street_pt = Vec3::new(0., 0.01, 4.2);
        // Camera looking toward the lamp's wet-cobble reflection angle.
        let street_l = (lamp.pos - street_pt).normalize();
        let view_dir = Vec3::new(-street_l.x, street_l.y, -street_l.z).normalize();
        assert_eq!(
            lamp_wall_visibility(street_pt, Vec3::Y, lamp.pos, &blockers),
            1.
        );
        let (street_pool, street_gleam) = eval_occluded_lamplight(
            &lamp,
            &TestSurface {
                point: street_pt,
                face: Vec3::Y,
                normal: Vec3::Y,
                view: view_dir,
                f0,
                roughness: wet_rough,
                streak: Vec3::Z.extend(1.6),
            },
            &blockers,
            true,
        );
        assert!(street_pool.x > 0.5 && street_pool.x > street_pool.z);
        assert!(
            street_gleam.x > 0.1,
            "expected wet-cobble gleam, got {street_gleam}"
        );

        // 2. Street-facing exterior wall and shallow front window recess remain illuminated,
        //    including oblique incidence (cos = 0.5 at 0.40 m recess depth -> 0.74 m raw ray travel
        //    but 0.37 m perpendicular wall depth after 0.03 m bias).
        let front_wall = Vec3::new(0., 1.5, 2.5);
        assert_eq!(
            lamp_wall_visibility(front_wall, Vec3::Z, lamp.pos, &blockers),
            1.
        );
        let front_recess = Vec3::new(0., 1.5, 2.15); // 0.35 m behind outer +Z wall
        assert_eq!(
            lamp_wall_visibility(front_recess, Vec3::Z, lamp.pos, &blockers),
            1.
        );
        // Oblique cos = 0.5 at 0.40 m recess depth on all four walls (+Z, -Z, +X, -X).
        let sin_60 = 0.75_f32.sqrt();
        for (label, recess_pt, face, oblique_dir) in [
            (
                "+Z recess cos=0.5",
                Vec3::new(0., 1.5, 2.10),
                Vec3::Z,
                Vec3::new(sin_60, 0., 0.5),
            ),
            (
                "-Z recess cos=0.5",
                Vec3::new(0., 1.5, -2.10),
                Vec3::NEG_Z,
                Vec3::new(sin_60, 0., -0.5),
            ),
            (
                "+X recess cos=0.5",
                Vec3::new(2.60, 1.5, 0.),
                Vec3::X,
                Vec3::new(0.5, 0., sin_60),
            ),
            (
                "-X recess cos=0.5",
                Vec3::new(-2.60, 1.5, 0.),
                Vec3::NEG_X,
                Vec3::new(-0.5, 0., sin_60),
            ),
        ] {
            let origin = recess_pt + face * WALL_SURFACE_BIAS_M;
            let oblique_lamp = origin + oblique_dir * 4.0;
            // Verify raw travel length inside the wall would exceed the 0.63 m old cutoff.
            let raw_travel_m = 0.37 / 0.5;
            assert!(raw_travel_m > WALL_RECESS_ALLOW_M + WALL_PENUMBRA_M);
            assert_eq!(
                lamp_wall_visibility(recess_pt, face, oblique_lamp, &blockers),
                1.,
                "{label} must remain illuminated by perpendicular wall depth"
            );
        }
        // Deep recess (0.70 m -> 0.67 m perpendicular depth > 0.63 m) stays blocked even at cos = 0.5.
        let deep_recess = Vec3::new(0., 1.5, 1.80);
        let deep_lamp =
            deep_recess + Vec3::Z * WALL_SURFACE_BIAS_M + Vec3::new(sin_60, 0., 0.5) * 4.0;
        assert_eq!(
            lamp_wall_visibility(deep_recess, Vec3::Z, deep_lamp, &blockers),
            0.
        );
        // Penumbra recess (0.60 m -> 0.57 m perpendicular depth in (0.55, 0.63)) softens smoothly.
        let mid_recess = Vec3::new(0., 1.5, 1.90);
        let mid_lamp =
            mid_recess + Vec3::Z * WALL_SURFACE_BIAS_M + Vec3::new(sin_60, 0., 0.5) * 4.0;
        let mid_vis = lamp_wall_visibility(mid_recess, Vec3::Z, mid_lamp, &blockers);
        assert!(
            mid_vis > 0. && mid_vis < 1.,
            "expected penumbra vis, got {mid_vis}"
        );
        // Grazing ray that exits through the adjacent +X wall (3.0 m away) stays fully blocked.
        let grazing_lamp = Vec3::new(0., 1.5, 2.13) + Vec3::new(0.9987, 0., 0.05).normalize() * 5.0;
        assert_eq!(
            lamp_wall_visibility(Vec3::new(0., 1.5, 2.10), Vec3::Z, grazing_lamp, &blockers),
            0.
        );
        // Low exterior lamp never leaks onto an interior floor (2.0 m behind +Z wall).
        assert_eq!(
            lamp_wall_visibility(
                Vec3::new(0., 0.1, 0.5),
                Vec3::Y,
                Vec3::new(0., 0.2, 3.5),
                &blockers
            ),
            0.
        );

        // 3. Behind the opaque building (back cobbles, back exterior wall, back recess,
        //    and interior room): exact zero visibility, zero pool, zero specular gleam.
        for (label, pt, face, normal) in [
            ("back cobbles", Vec3::new(0., 0.01, -3.5), Vec3::Y, Vec3::Y),
            (
                "back exterior wall",
                Vec3::new(0., 1.5, -2.5),
                Vec3::NEG_Z,
                Vec3::NEG_Z,
            ),
            (
                "back window recess",
                Vec3::new(0., 1.5, -2.15),
                Vec3::NEG_Z,
                Vec3::NEG_Z,
            ),
            ("interior floor", Vec3::new(0., 0.1, 0.5), Vec3::Y, Vec3::Y),
        ] {
            let vis = lamp_wall_visibility(pt, face, lamp.pos, &blockers);
            assert_eq!(vis, 0., "{label} leaked visibility {vis}");
            let (pool, gleam) = eval_occluded_lamplight(
                &lamp,
                &TestSurface {
                    point: pt,
                    face,
                    normal,
                    view: Vec3::new(0., 0.45, -0.89).normalize(),
                    f0,
                    roughness: wet_rough,
                    streak: Vec3::Z.extend(1.6),
                },
                &blockers,
                true,
            );
            assert_eq!(pool, Vec3::ZERO, "{label} leaked diffuse pool {pool}");
            assert_eq!(gleam, Vec3::ZERO, "{label} leaked wet gleam {gleam}");
        }

        // 4. Thin 0.35 m partition wall still blocks 100% of light bleed.
        let thin = single_blocker(
            Vec4::new(-4., -0.175, 4., 0.175),
            Vec4::new(-WALL_FOOTING_M, 3.5, 0., 0.),
        );
        assert_eq!(
            lamp_wall_visibility(
                Vec3::new(0., 0.01, -1.2),
                Vec3::Y,
                Vec3::new(0., 2.5, 1.8),
                &thin
            ),
            0.
        );
        assert_eq!(
            lamp_wall_visibility(
                Vec3::new(0., 0.01, 1.2),
                Vec3::Y,
                Vec3::new(0., 2.5, 1.8),
                &thin
            ),
            1.
        );

        // 5. Exact axis-aligned rays (zero delta on two axes) never produce NaN.
        let axis_vis = lamp_wall_visibility(
            Vec3::new(0., 2.5, -4.),
            Vec3::NEG_Z,
            Vec3::new(0., 2.5, 4.),
            &blockers,
        );
        assert!(axis_vis.is_finite() && axis_vis == 0.);
        let miss_axis_vis = lamp_wall_visibility(
            Vec3::new(5., 2.5, -4.),
            Vec3::NEG_Z,
            Vec3::new(5., 2.5, 4.),
            &blockers,
        );
        assert!(miss_axis_vis.is_finite() && miss_axis_vis == 1.);

        // 6. Real generated seed-42 settlement: every forge lamp lights its porch/street
        //    and bleeds zero behind its forge wall.
        let bundle = elnath_worldgen::generate(RegionId {
            seed: 42,
            x: 0,
            z: 0,
        })
        .unwrap();
        let valley = Valley::new(&bundle.region);
        let centre = Vec3::from_array(bundle.region.settlement.centre.metres());
        let packed = pack_wall_blockers(&valley.houses, Some(centre.xz()));
        assert_eq!(packed.count as usize, valley.houses.len());
        assert!(packed.count > 0 && packed.count as usize <= MAX_WALL_BLOCKERS);

        for house in valley
            .houses
            .iter()
            .filter(|h| h.kind == elnath_core::BuildingKind::Forge)
        {
            let [w, _, d] = house.size_mm.map(|mm| mm as f32 / 1000.);
            let base = Vec3::from_array(house.base.metres());
            let lamp = base + Vec3::new(w * 0.32, 2.66, d * 0.5 + 0.75);
            let front_cobble = base + Vec3::new(w * 0.32, 0.01, d * 0.5 + 1.1);
            let back_cobble = base + Vec3::new(w * 0.32, 0.01, -(d * 0.5 + 1.0));
            assert_eq!(
                lamp_wall_visibility(front_cobble, Vec3::Y, lamp, &packed),
                1.
            );
            assert_eq!(
                lamp_wall_visibility(back_cobble, Vec3::Y, lamp, &packed),
                0.
            );
        }

        // 7. Defensive cap when more than MAX_WALL_BLOCKERS buildings exist.
        let many: Vec<Building> = (0..20)
            .map(|i| {
                let mut b = valley.houses[0].clone();
                b.base.0[0] = i * 10_000;
                b.base.0[2] = 0;
                b
            })
            .collect();
        let capped = pack_wall_blockers(&many, Some(Vec2::ZERO));
        assert_eq!(capped.count as usize, MAX_WALL_BLOCKERS);
        // Nearest buildings (x = 0..150 m) are retained; the farthest (160..190 m) are dropped.
        assert!((capped.xz[0].x + capped.xz[0].z) * 0.5 < 1.);
        assert!((capped.xz[15].x + capped.xz[15].z) * 0.5 < 155.);
    }

    #[test]
    fn soak_populates_plaza_seam_and_wall_blockers_and_skips_steady_state() {
        let bundle = elnath_worldgen::generate(RegionId {
            seed: 42,
            x: 0,
            z: 0,
        })
        .unwrap();
        let valley = Valley::new(&bundle.region);
        let house_count = valley.houses.len() as u32;
        let plaza_paving = bundle
            .region
            .settlement
            .plaza
            .as_ref()
            .expect("seed 42 plaza");
        let plaza_at = Vec3::from_array(plaza_paving.centre.metres()) + Vec3::Y * 0.02;
        let outer = plaza_paving.size_xz_mm[0] as f32 / 2000.;
        let inner = outer - crate::street::CURB_WIDTH_M;

        #[derive(Resource, Default)]
        struct Meter {
            before: u64,
            allocs: u64,
        }

        let mut app = App::new();
        app.init_resource::<Assets<Masonry>>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Meter>()
            .insert_resource(Shade::from(WorldClock {
                time: TimeOfDay::Dusk,
                weather: Weather::Rain,
                ..WorldClock::at(42, 0)
            }))
            .insert_resource(valley)
            .insert_resource(PaneGlow(Vec3::new(3.2, 1.08, 0.15)))
            .add_systems(
                Update,
                (
                    (|mut m: ResMut<Meter>| m.before = crate::heap::count()).before(soak),
                    soak,
                    (|mut m: ResMut<Meter>| m.allocs += crate::heap::count() - m.before)
                        .after(soak),
                ),
            )
            .edit_schedule(Update, |s| {
                s.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
            });

        let cobble_mat = app
            .world_mut()
            .resource_mut::<Assets<Masonry>>()
            .add(Stuff::Cobble.material());
        let brick_mat = app
            .world_mut()
            .resource_mut::<Assets<Masonry>>()
            .add(Stuff::Brick.material());

        // Spawn square plaza outer slab (4 verts) and inner plaza rings (> 8 verts).
        let outer_mesh = app.world_mut().resource_mut::<Assets<Mesh>>().add(
            Plane3d::default()
                .mesh()
                .size(outer * 2., outer * 2.)
                .build(),
        );
        let mut ring_mesh = Mesh::new(
            bevy::mesh::PrimitiveTopology::TriangleList,
            bevy::asset::RenderAssetUsages::default(),
        );
        let ring_pts: Vec<[f32; 3]> = (0..12)
            .map(|i| {
                let a = std::f32::consts::TAU * i as f32 / 12.;
                let (s, c) = a.sin_cos();
                let edge = (inner / c.abs().max(1e-4)).min(inner / s.abs().max(1e-4));
                [edge * c, 0., edge * s]
            })
            .collect();
        ring_mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, ring_pts);
        let inner_mesh = app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .add(ring_mesh);

        app.world_mut().spawn((
            RegionVisual,
            Mesh3d(outer_mesh),
            MeshMaterial3d(cobble_mat.clone()),
            Transform::from_translation(plaza_at),
        ));
        app.world_mut().spawn((
            RegionVisual,
            Mesh3d(inner_mesh),
            MeshMaterial3d(cobble_mat.clone()),
            Transform::from_translation(plaza_at + Vec3::Y * 0.001),
        ));

        app.update();
        {
            let mats = app.world().resource::<Assets<Masonry>>();
            let cobble = &mats.get(&cobble_mat).unwrap().extension;
            let brick = &mats.get(&brick_mat).unwrap().extension;
            assert!((cobble.plaza.x - plaza_at.x).abs() < 1e-3);
            assert!((cobble.plaza.y - plaza_at.z).abs() < 1e-3);
            assert_eq!(cobble.plaza.z, 0.);
            assert!((cobble.plaza.w - outer).abs() < 1e-3);
            assert_eq!(brick.plaza, Vec4::ZERO);
            assert_eq!(cobble.blocker_meta.x, house_count);
            assert_eq!(brick.blocker_meta.x, house_count);
            assert_eq!(cobble.pane_glow, Vec4::new(3.2, 1.08, 0.15, 0.));
            assert_ne!(cobble.pane_rects[0][0], Vec4::ZERO);
            assert_eq!(brick.pane_glow, Vec4::ZERO);
            assert_eq!(brick.pane_rects[0][0], Vec4::ZERO);
        }

        // Steady-state frames do not mark Assets<Masonry> changed and make zero heap allocations.
        let tick = app.world().resource_ref::<Assets<Masonry>>().last_changed();
        app.world_mut().resource_mut::<Meter>().allocs = 0;
        for _ in 0..4 {
            app.update();
            assert_eq!(
                app.world().resource_ref::<Assets<Masonry>>().last_changed(),
                tick
            );
        }
        assert_eq!(
            app.world().resource::<Meter>().allocs,
            0,
            "steady-state masonry::soak frames must not allocate"
        );
    }

    #[test]
    fn cobble_seam_and_wall_occlusion_shader_contracts_match_rust() {
        let masonry_shader = include_str!("masonry.wesl");
        let gleam_shader = include_str!("gleam.wgsl");
        for snippet in [
            format!("const MAX_WALL_BLOCKERS = {MAX_WALL_BLOCKERS}u;"),
            format!("const COBBLE_SEAM_EPS_M = {COBBLE_SEAM_EPS_M};"),
            format!("const COBBLE_TILE_M = {COBBLE_TILE_M};"),
            format!("const COBBLE_COURSE_M = {COBBLE_COURSE_M};"),
            format!("const COBBLE_ROAD_TRANSITION_M = {COBBLE_ROAD_TRANSITION_M};"),
            "plaza: vec4<f32>,".to_owned(),
            "blocker_meta: vec4<u32>,".to_owned(),
            format!("blocker_xz: array<vec4<f32>, {MAX_WALL_BLOCKERS}>,"),
            format!("blocker_y: array<vec4<f32>, {MAX_WALL_BLOCKERS}>,"),
            "fn cobble_plaza_tiles(".to_owned(),
            "fn cobble_sector_turn(".to_owned(),
            "fn align_entering_road(".to_owned(),
            "fn unbroken_u(".to_owned(),
            "fn align_cobble_uv(".to_owned(),
            "fn lamp_wall_visibility(".to_owned(),
        ] {
            assert!(
                masonry_shader.contains(&snippet),
                "masonry.wesl missing: {snippet}"
            );
        }
        for snippet in [
            format!("const WALL_SURFACE_BIAS_M = {WALL_SURFACE_BIAS_M};"),
            format!("const WALL_RECESS_ALLOW_M = {WALL_RECESS_ALLOW_M};"),
            format!("const WALL_PENUMBRA_M = {WALL_PENUMBRA_M};"),
            "fn slab_interval(".to_owned(),
            "fn wall_blocker_visibility(".to_owned(),
            "fn lamp_eval(".to_owned(),
            "fn lamplight(".to_owned(),
        ] {
            assert!(
                gleam_shader.contains(&snippet),
                "gleam.wgsl missing: {snippet}"
            );
        }
    }

    /// A street along Z: plaster on the west side, a brick forge on the east.
    fn street() -> WallBlockers {
        let mut walls = WallBlockers {
            count: 2,
            ..Default::default()
        };
        walls.xz[0] = Vec4::new(-9., -4., -4., 4.);
        walls.xz[1] = Vec4::new(4., -4., 9., 4.);
        walls.y[0] = Vec4::new(-WALL_FOOTING_M, 4.5, -WALL_FOOTING_M - 1., 0.);
        walls.y[1] = Vec4::new(-WALL_FOOTING_M, 4.5, facade::STRING_M, 0.);
        walls
    }

    /// What level water at `at` mirrors for a camera at `eye`.
    fn mirrored(eye: Vec3, at: Vec3, rough: f32, walls: &WallBlockers) -> Vec4 {
        let ray = (at - eye).normalize().reflect(Vec3::Y);
        facade_mirror(at, ray, rough, walls, Vec3::ZERO).0
    }

    #[test]
    fn wet_setts_mirror_the_house_across_from_the_camera() {
        const SMOOTH: f32 = 0.055;
        let walls = street();
        let west = mirrored(Vec3::new(3., 1.6, 0.), Vec3::ZERO, SMOOTH, &walls);
        let east = mirrored(Vec3::new(-3., 1.6, 0.), Vec3::ZERO, SMOOTH, &walls);
        assert!(west.w > 0.99 && east.w > 0.99, "{west} {east}");
        // Plaster and brick keep their own hue, so the sides cannot be swapped.
        assert!((west.x / west.z - FACADE_PLASTER.x / FACADE_PLASTER.z).abs() < 1e-3);
        assert!((east.x / east.z - FACADE_BRICK.x / FACADE_BRICK.z).abs() < 1e-3);

        // The eave's image slides over the paving as the camera walks away.
        let edge = |eye_x: f32| {
            (0..4000)
                .map(|i| -3.9 + i as f32 * 0.002)
                .find(|&x| mirrored(Vec3::new(eye_x, 1.6, 0.), Vec3::X * x, SMOOTH, &walls).w < 0.5)
                .unwrap()
        };
        let [close, back] = [1., 3.].map(edge);
        // Similar triangles put the eave at x = (4.5 e - 1.6 * 4) / (4.5 + 1.6).
        for (eye, seen) in [(1., close), (3., back)] {
            let exact = (4.5 * eye - 1.6 * 4.) / (4.5 + 1.6);
            assert!((seen - exact).abs() < 0.05, "{eye}: {seen} {exact}");
        }
        assert!(back > close + 1.);

        // Without its wall, the same view returns to open sky.
        let mut gone = walls;
        gone.xz[0] = walls.xz[1];
        gone.y[0] = walls.y[1];
        gone.count = 1;
        let eye = Vec3::new(3., 1.6, 0.);
        assert_eq!(mirrored(eye, Vec3::ZERO, SMOOTH, &gone), Vec4::ZERO);
        gone.count = 0;
        assert_eq!(
            mirrored(-eye.with_y(-1.6), Vec3::ZERO, SMOOTH, &gone),
            Vec4::ZERO
        );
        // Ground inside a footprint shows nothing.
        assert_eq!(mirrored(eye, Vec3::X * -6., SMOOTH, &walls), Vec4::ZERO);
    }

    #[test]
    fn packed_forges_mirror_brick_below_the_string_course_and_plaster_above() {
        let bundle = elnath_worldgen::generate(RegionId {
            seed: 42,
            x: 0,
            z: 0,
        })
        .unwrap();
        let houses = &bundle.region.settlement.buildings;
        let walls = pack_wall_blockers(houses, None);
        assert_eq!(walls.count as usize, houses.len());
        let mut forges = 0;
        for (i, house) in houses.iter().enumerate() {
            let base = Vec3::from_array(house.base.metres());
            let alone = single_blocker(walls.xz[i], walls.y[i]);
            let west = Vec3::new(walls.xz[i].x - 3., base.y, base.z);
            // The wall colour that a ray meets at a height above the house base.
            let hue_at = |height: f32| {
                let ray = Vec3::new(3., height, 0.).normalize();
                let seen = facade_mirror(west, ray, 0.055, &alone, Vec3::ZERO).0;
                assert!(seen.w > 0.99, "{height}: {seen}");
                seen.x / seen.z
            };
            let forge = house.kind == BuildingKind::Forge;
            forges += usize::from(forge);
            let plaster = FACADE_PLASTER.x / FACADE_PLASTER.z;
            let ground = if forge {
                FACADE_BRICK.x / FACADE_BRICK.z
            } else {
                plaster
            };
            for (height, hue) in [
                (0.1, ground),
                (1.2, ground),
                (2.39, ground),
                (2.41, plaster),
                (3., plaster),
            ] {
                if height + 0.5 < walls.y[i].y - base.y {
                    assert!((hue_at(height) - hue).abs() < 1e-3, "{i} {height}");
                }
            }
            if forge {
                assert!(walls.y[i].y - base.y > 3.5, "the forge has an upper storey");
            }
        }
        assert!(forges > 0 && forges < houses.len());
    }

    /// Up to six houses each of the low cottages, the tall ones and the forges.
    fn sampled_houses() -> [Vec<&'static Building>; 3] {
        let classes = [(false, false), (false, true), (true, true)].map(|class| {
            facade::tests::houses()
                .filter(|h| (h.kind == BuildingKind::Forge, facade::two_storeys(h)) == class)
                .take(6)
                .collect::<Vec<_>>()
        });
        assert!(classes.iter().all(|class| class.len() == 6));
        classes
    }

    /// One packed house, and the point on the ground below its front door.
    fn packed_alone(house: &Building) -> (WallBlockers, Vec3) {
        let walls = pack_wall_blockers(std::slice::from_ref(house), None);
        assert_eq!(walls.count, 1);
        let base = Vec3::from_array(house.base.metres());
        (walls, base + Vec3::Z * house.size_mm[2] as f32 / 2000.)
    }

    /// The numbers in `const NAME = ...;` of `masonry.wesl`.
    fn shader_numbers(name: &str) -> Vec<f32> {
        let shader = include_str!("masonry.wesl");
        let start = format!("\nconst {name} = ");
        assert_eq!(shader.matches(&start).count(), 1, "{name}");
        let (_, value) = shader.split_once(&start).unwrap();
        let (value, _) = value.split_once(';').unwrap();
        let value = match value.split_once('(') {
            Some((_, list)) => list.strip_suffix(')').unwrap(),
            None => value,
        };
        value.split(", ").map(|n| n.parse().unwrap()).collect()
    }

    #[test]
    fn mirrored_parts_match_the_facade_mesh() {
        // The verge slates stop 2 mm short of the eave.
        const TOLERANCE_M: f32 = 0.0025;
        let off = std::cell::RefCell::new(Vec::new());
        let close = |label: &str, found: f32, mesh: f32, tolerance: f32| {
            if (found - mesh).abs() > tolerance {
                off.borrow_mut().push(format!("{label}: {found} {mesh}"));
            }
        };
        for (class, houses) in sampled_houses().into_iter().enumerate() {
            for house in houses {
                let (walls, door) = packed_alone(house);
                let base = door.with_z(house.base.metres()[2]);
                let (xz, y) = (walls.xz[0], walls.y[0]);
                let half = Vec2::new(xz.z - xz.x, xz.w - xz.y) / 2.;
                let parts = facade::pieces(house);
                let bounds = |name: &str| {
                    parts
                        .iter()
                        .filter(|part| part.name == name)
                        .map(facade::tests::bounds)
                        .reduce(|[a, b], [lo, hi]| [a.min(lo), b.max(hi)])
                };
                let [eave, ridge] = [y.y, y.w].map(|v| v - base.y);
                close("eave", eave, facade::wall_height(house), TOLERANCE_M);

                let shell = bounds("roof").unwrap();
                // The slates overhang the shell's fascia.
                let slates = bounds("slate courses").unwrap();
                let [lo, hi] = [shell[0].min(slates[0]), shell[1].max(slates[1])];
                for (label, found, mesh) in [
                    ("roof west", -half.x - facade::EAVE_M, lo.x),
                    ("roof east", half.x + facade::EAVE_M, hi.x),
                    ("roof back", -half.y - facade::EAVE_M, lo.z),
                    ("roof front", half.y + facade::EAVE_M, hi.z),
                    ("ridge", ridge, shell[1].y),
                ] {
                    close(label, found, mesh, TOLERANCE_M);
                }

                let rect = |label: &str, rect: Vec4, [lo, hi]: [Vec3; 2], tolerance: f32| {
                    let mesh = Vec4::new(lo.x, lo.y, hi.x, hi.y);
                    let sides = rect.to_array().into_iter().zip(mesh.to_array());
                    for (side, (found, mesh)) in
                        ["min x", "min y", "max x", "max y"].into_iter().zip(sides)
                    {
                        close(&format!("{label} {side}"), found, mesh, tolerance);
                    }
                };
                rect(
                    "fanlight",
                    FACADE_FANLIGHT_RECT,
                    bounds("door fanlight").unwrap(),
                    TOLERANCE_M,
                );
                rect("door", FACADE_DOOR_RECT, bounds("door").unwrap(), 0.1);
                // Only the lantern's glass is mirrored, not its rod, cap and base.
                let lamp = parts
                    .iter()
                    .find(|part| part.name == "porch lamp" && part.finish == Finish::Glass)
                    .map(facade::tests::bounds)
                    .unwrap();
                rect("lamp", FACADE_LAMP_RECT, lamp, TOLERANCE_M);
                close(
                    "lamp out",
                    FACADE_LAMP_M,
                    (lamp[0].z + lamp[1].z) / 2. - half.y,
                    TOLERANCE_M,
                );

                let two = facade::two_storeys(house);
                assert_eq!(two, class > 0);
                for (slot, name) in [(2, "oriel"), (3, "balcony deck"), (3, "balcony rail")] {
                    assert_eq!(walls.panes[0][slot] != Vec4::ZERO, two, "{name}");
                    assert_eq!(bounds(name).is_some(), two, "{name}");
                }
                if !two {
                    continue;
                }

                // The canted body, without the corbels and the proud stone courses.
                let [lo, hi] = bounds("oriel").unwrap();
                let middle = (lo.x + hi.x) / 2.;
                close("oriel x", oriel_x(0, &walls) - base.x, middle, TOLERANCE_M);
                close("oriel half", FACADE_ORIEL.x, (hi.x - lo.x) / 2., 0.031);
                close("oriel out", FACADE_ORIEL.z, hi.z - half.y, 0.031);
                close("oriel top", eave - FACADE_ORIEL_SPAN.y, hi.y, TOLERANCE_M);
                assert!(FACADE_ORIEL_SPAN.x > lo.y && FACADE_ORIEL_SPAN.x < lo.y + 0.25);
                // Its glass is level with the plain window.
                let plain = walls.panes[0][2] - Vec4::new(base.x, base.y, base.x, base.y);
                let bay = parts
                    .iter()
                    .filter(|part| part.name == "window panes")
                    .map(facade::tests::bounds)
                    .filter(|[lo, hi]| {
                        hi.z > half.y + 0.2 && (lo.x + hi.x).signum() == middle.signum()
                    })
                    .reduce(|[a, b], [lo, hi]| [a.min(lo), b.max(hi)])
                    .unwrap();
                close(
                    "oriel glass",
                    FACADE_ORIEL_GLASS.x,
                    (bay[1].x - bay[0].x) / 2.,
                    0.02,
                );
                close("oriel sill", plain.y, bay[0].y, 0.12);
                close("oriel head", plain.w, bay[1].y, 0.12);

                let [lo, hi] = bounds("balcony deck").unwrap();
                for (label, found, mesh) in [
                    ("deck west", FACADE_DECK_RECT.x, lo.x),
                    ("deck east", FACADE_DECK_RECT.z, hi.x),
                    ("deck out", FACADE_DECK_RECT.w, hi.z - half.y),
                    ("deck underside", FACADE_DECK_M, lo.y),
                ] {
                    close(label, found, mesh, TOLERANCE_M);
                }
                let rail = bounds("balcony rail").unwrap();
                rect("rail", FACADE_RAIL_RECT, rail, TOLERANCE_M);
                close("rail out", FACADE_RAIL_M, rail[1].z - half.y, 0.016);
            }
        }
        let off = off.into_inner();
        assert!(off.is_empty(), "{off:#?}");
    }

    #[test]
    fn mirrored_rail_covers_as_much_as_its_iron() {
        let house = sampled_houses()[1][0];
        let front = house.size_mm[2] as f32 / 2000.;
        let faces: Vec<[Vec2; 3]> = facade::pieces(house)
            .iter()
            .filter(|part| part.name == "balcony rail")
            .flat_map(|part| floats::<3>(&part.mesh, Mesh::ATTRIBUTE_POSITION))
            .map(Vec3::from_array)
            .collect::<Vec<_>>()
            .as_chunks::<3>()
            .0
            .iter()
            // The front rail only. Both returns stand nearer to the wall.
            .filter(|face| face.iter().all(|p| p.z > front + 0.55))
            .map(|face| face.map(|p| p.xy()))
            .collect();
        let solid = |p: Vec2| {
            faces.iter().any(|[a, b, c]| {
                let sides = [(a, b), (b, c), (c, a)].map(|(a, b)| (*b - *a).perp_dot(p - *a));
                let area = (*b - *a).perp_dot(*c - *a);
                area.abs() > 1e-9 && sides.iter().all(|s| s * area >= 0.)
            })
        };
        const STEPS: [u32; 2] = [400, 200];
        let rect = FACADE_RAIL_RECT;
        let mut hits = 0;
        for ix in 0..STEPS[0] {
            for iy in 0..STEPS[1] {
                let at = (Vec2::new(ix as f32, iy as f32) + 0.5)
                    / Vec2::new(STEPS[0] as f32, STEPS[1] as f32);
                hits += u32::from(solid(rect.xy() + (rect.zw() - rect.xy()) * at));
            }
        }
        let share = hits as f32 / (STEPS[0] * STEPS[1]) as f32;
        assert!((share - FACADE_RAIL_COVER).abs() < 0.02, "{share}");
    }

    #[test]
    fn mirrored_roof_follows_roof_y_and_leaves_no_gap_at_the_eave() {
        for house in sampled_houses()
            .into_iter()
            .flat_map(|class| class.into_iter().take(2))
        {
            let (walls, door) = packed_alone(house);
            let (xz, y) = (walls.xz[0], walls.y[0]);
            let size = Vec2::new(xz.z - xz.x, xz.w - xz.y);
            let [eave, ridge] = [y.y, y.w].map(|v| v - door.y);
            let span = size.x + 2. * facade::EAVE_M;
            let shown = |from: Vec3, ray: Vec3| house_hit(0, from, ray.normalize(), 0., &walls);
            for i in 0..=200 {
                let x = (i as f32 / 200. - 0.5) * span;
                let want = facade::roof_y(size, [eave, ridge], x);
                let prism = |p: Vec2| eave + (ridge - eave) * p.y * (1. - x.abs() / (p.x * span));
                let union = prism(FACADE_ROOF_LOWER).max(prism(FACADE_ROOF_UPPER));
                assert!((union - want).abs() < 1e-3, "{x}: {union} {want}");

                // A level ray into the gable meets the same outline.
                let from = door + Vec3::new(x, want, 4.);
                let above = shown(from + Vec3::Y * 0.01, Vec3::NEG_Z);
                assert_eq!(above.cover, 0., "{x}");
                if want - eave > 0.3 {
                    let below = shown(from - Vec3::Y * 0.25, Vec3::NEG_Z);
                    assert!(below.cover > 0.99, "{x}: {below:?}");
                    assert_eq!(below.part, HousePart::Gable);
                }
            }

            // Climb from the wall past the eave to the sky, from the side, the
            // gable end and a corner.
            let centre = door - Vec3::Z * size.y / 2.;
            for (from, aim) in [
                (Vec3::new(-size.x / 2. - 5., 0., 0.), Vec3::X),
                (Vec3::new(0.3, 0., size.y / 2. + 5.), Vec3::NEG_Z),
                (
                    Vec3::new(-size.x / 2. - 3., 0., size.y / 2. + 3.),
                    Vec3::new(1., 0., -1.).normalize(),
                ),
            ] {
                let mut parts = Vec::new();
                let mut last = 1_f32;
                for i in 0..=8000 {
                    let hit = shown(centre + from, aim + Vec3::Y * (0.2 + i as f32 * 5e-4));
                    assert!(hit.cover <= last + 1e-4, "gap at step {i}: {last} {hit:?}");
                    last = hit.cover;
                    if hit.cover > 0.5 && !parts.contains(&hit.part) {
                        parts.push(hit.part);
                    }
                }
                assert_eq!(last, 0.);
                assert!(parts.contains(&HousePart::Soffit), "{aim}: {parts:?}");
                assert!(parts.len() >= 2, "{aim}: {parts:?}");
            }

            // Across a wide street the slates show above the eave.
            let from = centre - Vec3::X * (size.x / 2. + 7.);
            let knee = Vec3::new(-size.x / 4., eave + 0.3 * (ridge - eave), 0.);
            let hit = shown(
                from + Vec3::Y * eave * 0.9,
                centre + knee - from - Vec3::Y * eave * 0.9,
            );
            assert_eq!(hit.part, HousePart::Slate, "{hit:?}");
            assert!(hit.cover > 0.9, "{hit:?}");
        }
    }

    #[test]
    fn mirrored_oriel_takes_the_side_across_from_the_plain_window() {
        let mut sides = [0; 2];
        for (class, houses) in sampled_houses().into_iter().enumerate() {
            for house in houses {
                let (mut walls, door) = packed_alone(house);
                let window_x = walls.panes[0][1].xy().midpoint(walls.panes[0][1].zw()).x - door.x;
                let level = facade::ORIEL_FOOT_M + 0.6;
                // A level ray into the upper wall on either side of the door.
                let parts = [-1., 1.].map(|side| {
                    let from = door + Vec3::new(side * window_x, level, 3.);
                    house_hit(0, from, Vec3::NEG_Z, 0., &walls).part
                });
                if class == 0 {
                    assert!(!parts.contains(&HousePart::Oriel), "{parts:?}");
                    continue;
                }
                let plain_x = walls.panes[0][2].xy().midpoint(walls.panes[0][2].zw()).x;
                let east = plain_x < door.x;
                sides[usize::from(east)] += 1;
                assert_eq!(parts[usize::from(east)], HousePart::Oriel);
                assert_eq!(parts[usize::from(!east)], HousePart::Front);

                // A ray along the wall meets the bay and misses the flat front.
                let side = if east { 1. } else { -1. };
                let along = door + Vec3::new(side * (window_x + 4.), level, 0.2);
                let hit = house_hit(0, along, Vec3::X * -side, 0., &walls);
                assert_eq!(hit.part, HousePart::Oriel);
                assert!(hit.cover > 0.9, "{hit:?}");
                walls.panes[0][2] = Vec4::ZERO;
                assert_eq!(house_hit(0, along, Vec3::X * -side, 0., &walls).cover, 0.);
            }
        }
        assert!(sides.iter().all(|&n| n > 0), "{sides:?}");
    }

    #[test]
    fn mirrored_balcony_hides_low_door_glass_and_its_rail_dims_the_rest() {
        const FROM_WALL_M: f32 = 3.;
        for house in sampled_houses().into_iter().skip(1).flatten() {
            let (walls, door) = packed_alone(house);
            let mut bare = walls;
            // Move the glass to another slot, which keeps it lit without a balcony.
            bare.panes[0].swap(0, 3);
            bare.panes[0][3] = Vec4::ZERO;
            let glass = walls.panes[0][3] - Vec4::new(door.x, door.y, door.x, door.y);
            let look = |walls: &WallBlockers, height: f32| {
                let ray = Vec3::new(0., height, -FROM_WALL_M).normalize();
                let from = door + Vec3::Z * FROM_WALL_M;
                let (body, glow) = facade_mirror(from, ray, 0., walls, Vec3::ONE);
                (body, glow.x)
            };
            // The ray to this height passes the middle of the deck.
            let low = facade::DECK_TOP_M + 0.25;
            assert!(glass.y < low - 0.1 && glass.w > 3.7, "{glass}");
            assert!(look(&bare, low).1 > 0.99);
            let (stone, glow) = look(&walls, low);
            assert!(glow < 1e-3, "{glow}");
            assert!((stone.x / stone.z - FACADE_STONE.x / FACADE_STONE.z).abs() < 1e-3);
            // This one clears the deck and passes between the top and bottom rails.
            let middle = 3.6;
            let (_, open) = look(&bare, middle);
            let (_, railed) = look(&walls, middle);
            assert!(open > 0.99, "{open}");
            assert!(
                (railed / open - (1. - FACADE_RAIL_COVER)).abs() < 1e-3,
                "{railed}"
            );
        }
    }

    #[test]
    fn a_hit_in_front_of_the_balcony_takes_no_rail_or_deck() {
        const ROUGH: f32 = 0.3;
        const FROM_WALL_M: f32 = 3.;
        for house in sampled_houses().into_iter().skip(1).flatten() {
            let (walls, door) = packed_alone(house);
            let mut bare = walls;
            bare.panes[0].swap(0, 3);
            bare.panes[0][3] = Vec4::ZERO;
            let from = door + Vec3::Z * FROM_WALL_M;
            let same = |hit: HouseHit, ray: Vec3, rough: f32| {
                house_look(hit, from, ray, rough, &walls)
                    == house_look(hit, from, ray, rough, &bare)
            };

            // Just below the deck the ray meets the front wall first. It would reach
            // the deck's height inside the house, within the blur of the deck's root.
            let ray = Vec3::new(0., FACADE_DECK_M - 0.05, -FROM_WALL_M).normalize();
            let hit = house_hit(0, from, ray, ROUGH, &walls);
            let deck_m = FACADE_DECK_M / ray.y;
            assert_eq!(hit.part, HousePart::Front);
            assert!(hit.cover > 0. && hit.enter < deck_m);
            assert!(-(FROM_WALL_M + ray.z * deck_m) < facade_blur(ROUGH, deck_m));
            assert!(same(hit, ray, ROUGH));

            // A part just short of each crossing hides it, and one just past does not.
            // Sharp edges keep the rail's blur off the ray that aims at the deck.
            let rail = Vec3::new(0., 3., FACADE_RAIL_M - FROM_WALL_M);
            let deck = Vec3::new(0., FACADE_DECK_M, 0.3 - FROM_WALL_M);
            for crossing in [rail, deck] {
                let (ray, travel) = (crossing.normalize(), crossing.length());
                let at = |enter| HouseHit {
                    b: 0,
                    part: HousePart::Oriel,
                    enter,
                    cover: 1.,
                };
                assert!(same(at(travel - 0.1), ray, 0.), "{crossing}");
                assert!(!same(at(travel + 0.1), ray, 0.), "{crossing}");
            }
        }
    }

    #[test]
    fn a_nearer_house_hides_the_parts_of_the_one_behind() {
        const ROUGH: f32 = 0.055;
        let house = sampled_houses()[1][0];
        let (one, door) = packed_alone(house);
        let depth = house.size_mm[2] as f32 / 1000.;
        // The same house twice along Z, so the nearer one hides the other.
        let pair = |swap: bool| {
            let mut pair = one;
            pair.count = 2;
            let (near, far) = if swap { (1, 0) } else { (0, 1) };
            let back = Vec4::new(0., depth + 2., 0., depth + 2.);
            (pair.xz[near], pair.xz[far]) = (one.xz[0], one.xz[0] - back);
            (pair.y[near], pair.y[far]) = (one.y[0], one.y[0]);
            (pair.panes[near], pair.panes[far]) = (one.panes[0], one.panes[0]);
            pair
        };
        let [pair, swapped] = [false, true].map(pair);
        let mut far = one;
        far.xz[0] = pair.xz[1];
        let (mut hidden, mut open) = (0, 0);
        for from in [Vec3::Z * 3., Vec3::new(1.5, 0., 4.), Vec3::new(-5., 0., 2.)] {
            for turn in -60..=60 {
                for climb in 0..=40 {
                    let (x, z) = (turn as f32 * 0.02).sin_cos();
                    let ray = Vec3::new(x, climb as f32 * 0.05, -z).normalize();
                    let see = |walls| facade_mirror(door + from, ray, ROUGH, walls, Vec3::ONE);
                    let (both, glow) = see(&pair);
                    let (other, other_glow) = see(&swapped);
                    assert!((both - other).abs().max_element() < 1e-5, "{ray}");
                    assert!((glow - other_glow).abs().max_element() < 1e-5, "{ray}");
                    let (alone, alone_glow) = see(&one);
                    if alone.w > 0.9999 {
                        hidden += 1;
                        assert!((both - alone).abs().max_element() < 2e-4, "{ray}");
                        assert!((glow - alone_glow).abs().max_element() < 2e-4, "{ray}");
                    } else if alone.w == 0. {
                        let (behind, behind_glow) = see(&far);
                        open += usize::from(behind.w > 0.);
                        assert!((both - behind).abs().max_element() < 1e-5, "{ray}");
                        assert!((glow - behind_glow).abs().max_element() < 1e-5, "{ray}");
                    }
                }
            }
        }
        assert!(hidden > 1000 && open > 50, "{hidden} {open}");
    }

    #[test]
    fn mirrored_door_and_lantern_light_the_front_at_night_only() {
        let house = sampled_houses()[0][0];
        let (walls, door) = packed_alone(house);
        let from = door + Vec3::Z * 3.;
        let look = |at: Vec3, emission: Vec3| {
            facade_mirror(from, (door + at - from).normalize(), 0., &walls, emission)
        };
        let (leaf, dark) = look(Vec3::new(0., 1., 0.), Vec3::ONE);
        assert!((leaf.x / leaf.z - FACADE_DOOR.x / FACADE_DOOR.z).abs() < 1e-3);
        assert_eq!(dark, Vec3::ZERO);
        let fanlight = FACADE_FANLIGHT_RECT
            .xy()
            .midpoint(FACADE_FANLIGHT_RECT.zw());
        let lantern = FACADE_LAMP_RECT.xy().midpoint(FACADE_LAMP_RECT.zw());
        for (at, bright) in [
            (fanlight.extend(0.), 0.6),
            (lantern.extend(FACADE_LAMP_M), 0.9),
        ] {
            assert!(look(at, Vec3::ONE).1.x > bright, "{at}");
            assert_eq!(look(at, Vec3::ZERO).1, Vec3::ZERO);
        }
    }

    #[test]
    fn mirrored_wall_tints_average_the_facade_kit() {
        let linear = |rgb: u32| {
            let [_, r, g, b] = rgb.to_be_bytes();
            Vec3::from([r, g, b].map(|v| Srgba::gamma_function(v as f32 / 255.)))
        };
        let plaster =
            facade::PLASTERS.into_iter().map(linear).sum::<Vec3>() / facade::PLASTERS.len() as f32;
        let stone =
            facade::STONES.into_iter().map(linear).sum::<Vec3>() / facade::STONES.len() as f32;
        // Doors are painted in the brick or the timber tint.
        let door = linear(facade::BRICK).midpoint(linear(facade::WOOD));
        // All of them are rounded to three decimals.
        for (tint, kit) in [
            (FACADE_PLASTER, plaster),
            (FACADE_BRICK, linear(facade::BRICK)),
            (FACADE_SLATE, linear(facade::SLATE)),
            (FACADE_SOFFIT, linear(facade::FASCIA)),
            (FACADE_GABLE, linear(facade::GABLE)),
            (FACADE_DOOR, door),
            (FACADE_WOOD, linear(facade::WOOD)),
            (FACADE_STONE, stone),
            (FACADE_IRON, linear(facade::IRON)),
        ] {
            assert!((tint - kit).abs().max_element() <= 0.000_51, "{tint} {kit}");
        }
    }

    #[test]
    fn mirrored_houses_fade_out_for_rays_parallel_to_a_wall() {
        let walls = single_blocker(Vec4::new(4., -4., 9., 4.), Vec4::new(-0.5, 4.5, -1.5, 0.));
        // The feather is at its steepest 1.5 / width. A tenth more covers f32 rounding.
        let limit = |moved_m: f32| 1.1 * 1.5 / FACADE_EDGE_M * moved_m;
        for rough in [0., 0.055, 0.2, 0.38] {
            // Exactly parallel, then grazing the side wall from either side.
            for drift in [0., 1e-7, 1e-5, 0.001, 0.01, -0.001, -0.01, -0.1] {
                let ray = Vec3::new(1., 0.2, drift).normalize();
                let cover = |z: f32| {
                    facade_mirror(Vec3::Z * z, ray, rough, &walls, Vec3::ZERO)
                        .0
                        .w
                };
                assert!(cover(0.) > 0.9, "{rough} {drift}");
                assert!((cover(3.9999) - cover(4.0001)).abs() < limit(2e-4));
                if drift >= 0. {
                    assert!(cover(3.9999) < 1e-3, "{rough} {drift}");
                    assert_eq!(cover(4.0001), 0.);
                }
                let mut last = cover(3.);
                for i in 1..=20_000 {
                    let z = 3. + i as f32 * 1e-4;
                    let next = cover(z);
                    assert!((next - last).abs() < limit(1e-4), "{rough} {drift} {z}");
                    last = next;
                }
                assert_eq!(last, 0.);
            }
            // The eave fades the same way as a ray climbs past it.
            let climb = |i: u32| {
                let ray = Vec3::new(4., 4. + i as f32 * 1e-4, 0.).normalize();
                facade_mirror(Vec3::ZERO, ray, rough, &walls, Vec3::ZERO)
                    .0
                    .w
            };
            for i in 1..=6_000 {
                assert!((climb(i) - climb(i - 1)).abs() < limit(1e-4), "{rough} {i}");
            }
            assert_eq!(climb(6_000), 0.);
        }
    }

    #[test]
    fn dry_paving_and_plaster_never_mirror_houses() {
        let pool = |wet: f32, pooling: f32, level: f32| {
            Basin {
                patches: 0.9,
                mid: 0.9,
                micro: 0.9,
                mortar: 1.,
                gutter: 1.,
            }
            .mask(wet, pooling, level, 2.)
        };
        let near = |stuff: Stuff| f32::from(stuff.weathered().pooling > 0.9);
        let shown = |stuff: Stuff, wet: f32, level: f32| {
            let puddle = pool(wet, stuff.weathered().pooling, level);
            facade_polish(near(stuff), puddle, 0.055, 0.4)
        };
        assert!(shown(Stuff::Cobble, 1., 1.) > 0.9);
        assert_eq!(shown(Stuff::Cobble, 0., 1.), 0.);
        assert_eq!(shown(Stuff::Cobble, 1., 0.), 0.);
        for stuff in [
            Stuff::Plaster,
            Stuff::Brick,
            Stuff::Stone,
            Stuff::Slate,
            Stuff::Timber,
            Stuff::Iron,
        ] {
            assert_eq!(shown(stuff, 1., 1.), 0., "{stuff:?}");
        }
    }

    #[test]
    fn mirrored_houses_fade_smoothly_and_stay_finite() {
        // Rougher setts show less of the house, down to none.
        let mut last = 1_f32;
        for i in 0..=100 {
            let share = facade_polish(1., 1., i as f32 / 100., 0.4);
            assert!(share <= last && last - share < 0.08, "{i}: {last} {share}");
            last = share;
        }
        assert_eq!(facade_polish(1., 1., FACADE_ROUGH_FADE[1], 0.4), 0.);

        // A house backing away leaves without a step before the search radius.
        let ray = Vec3::new(1., 0.05, 0.).normalize();
        let mut last = 1_f32;
        for i in 0..=400 {
            let near_x = 1. + i as f32 * 0.05;
            let walls = single_blocker(
                Vec4::new(near_x, -4., near_x + 6., 4.),
                Vec4::new(-0.5, 5., 0., 0.),
            );
            let cover = facade_mirror(Vec3::ZERO, ray, 0.1, &walls, Vec3::ZERO).0.w;
            assert!(cover <= last + 1e-6 && last - cover < 0.02, "{near_x}");
            if near_x >= FACADE_FADE_M[1] {
                assert_eq!(cover, 0.);
            }
            last = cover;
        }

        // Turning across a house shows soft outer edges and no line at the
        // corner where its two visible walls meet.
        let walls = single_blocker(Vec4::new(3., 3., 8., 8.), Vec4::new(-0.5, 5., 0., 0.));
        let turned = |angle: f32| {
            let (z, x) = angle.sin_cos();
            let ray = Vec3::new(x, 0.2, z).normalize();
            facade_mirror(Vec3::ZERO, ray, 0.1, &walls, Vec3::ZERO).0.w
        };
        let mut last = turned(0.);
        assert_eq!(last, 0.);
        for i in 1..=20_000 {
            let angle = std::f32::consts::FRAC_PI_2 * i as f32 / 20_000.;
            let cover = turned(angle);
            assert!((cover - last).abs() < 0.02, "{angle}: {last} {cover}");
            if (0.4..1.17).contains(&angle) {
                assert!(cover > 0.99, "{angle}: {cover}");
            }
            last = cover;
        }
        assert_eq!(last, 0.);

        // Every direction and roughness over a full block stays bounded, and
        // the search touches no heap.
        let mut full = WallBlockers {
            count: u32::MAX,
            ..street()
        };
        for b in 2..MAX_WALL_BLOCKERS {
            let x = b as f32 * 2.;
            full.xz[b] = Vec4::new(x, 5., x + 1., 6.);
            full.y[b] = Vec4::new(-0.5, 3., 0., 0.);
        }
        // Real roofs, bays and balconies take the last slots, south of the street.
        for (slot, house) in sampled_houses()
            .into_iter()
            .flatten()
            .step_by(4)
            .enumerate()
        {
            let b = MAX_WALL_BLOCKERS - 1 - slot;
            let (one, door) = packed_alone(house);
            let shift = Vec2::new(slot as f32 * 7. - 14., -9.) - door.xz();
            full.xz[b] = one.xz[0] + Vec4::new(shift.x, shift.y, shift.x, shift.y);
            full.y[b] = one.y[0] - Vec4::splat(door.y);
            let shift = Vec4::new(shift.x, -door.y, shift.x, -door.y);
            full.panes[b] = one.panes[0].map(|pane| {
                if pane == Vec4::ZERO {
                    pane
                } else {
                    pane + shift
                }
            });
        }
        let allocated = crate::heap::allocs(|| {
            for step in 0..720 {
                let (z, x) = (step as f32 * 0.5).to_radians().sin_cos();
                for y in [0., 1e-7, 0.05, 0.7, 50.] {
                    let ray = Vec3::new(x, y, z).normalize();
                    for rough in [0., 0.055, 0.38, 1.] {
                        // On a wall line, beside it, and in the open.
                        for at in [Vec3::X * 4., Vec3::X * 3.999, Vec3::ZERO] {
                            let glow = Vec3::splat(3.2);
                            let (seen, lit) = facade_mirror(at, ray, rough, &full, glow);
                            assert!(lit.is_finite() && lit.min_element() >= 0.);
                            assert!(lit.max_element() <= PANE_GLOW_CAP);
                            assert!(seen.is_finite());
                            assert!(seen.min_element() >= 0. && seen.max_element() <= 1.);
                        }
                    }
                }
            }
        });
        assert_eq!(allocated, 0);
    }

    #[test]
    fn only_a_wet_visible_lit_pane_adds_reflected_glow() {
        const ROUGH: f32 = 0.055;
        let paper = Vec3::new(3.2, 1.08, 0.15);
        let spans = Vec4::new(-0.5, 5., 0., 0.);
        let pane = |x0: f32| Vec4::new(x0, 1., x0 + 0.8, 2.);
        // A house facing +Z at z = -4, with a window each side of its wall.
        let house = (
            Vec4::new(-3., -10., 3., -4.),
            [pane(-2.2), pane(1.4), Vec4::ZERO, Vec4::ZERO],
        );
        // An unglazed house behind it, or one that hides it.
        let behind = Vec4::new(-3., -14., 3., -11.);
        let before = Vec4::new(-3., -3., 3., -2.);
        let (on_pane, on_wall) = (Vec3::new(-1.8, 1.5, -4.), Vec3::new(0., 1.5, -4.));
        let cases = [(on_pane, behind), (on_wall, behind), (on_pane, before)];
        let mut checked = 0;
        for emission in [paper, Vec3::ZERO] {
            for puddle in [1., 0.] {
                for (location, (target, other)) in cases.into_iter().enumerate() {
                    let ray = (target - Vec3::Y * 0.01).normalize();
                    let [seen, reversed] = [false, true].map(|swap| {
                        let mut walls = WallBlockers {
                            count: 2,
                            ..Default::default()
                        };
                        let (first, second) = if swap { (1, 0) } else { (0, 1) };
                        walls.xz[first] = house.0;
                        walls.panes[first] = house.1;
                        walls.xz[second] = other;
                        walls.y[0] = spans;
                        walls.y[1] = spans;
                        let (_, glow) = facade_mirror(Vec3::Y * 0.01, ray, ROUGH, &walls, emission);
                        glow * facade_polish(1., puddle, ROUGH, ray.y)
                    });
                    for glow in [seen, reversed] {
                        checked += 1;
                        assert!(glow.is_finite());
                        let adds = emission != Vec3::ZERO && puddle > 0. && location == 0;
                        assert_eq!(glow.max_element() > 0., adds, "{location} {glow}");
                        assert!(glow.min_element() >= 0.);
                        assert!(glow.max_element() <= PANE_GLOW_CAP);
                    }
                    assert!((seen - reversed).abs().max_element() < 1e-5);
                }
            }
        }
        assert_eq!(checked, 24);
    }

    #[test]
    fn mirrored_panes_fade_out_by_eighteen_metres() {
        let mirrored = |distance: f32| {
            let mut walls = single_blocker(
                Vec4::new(-30., -distance - 6., 30., -distance),
                Vec4::new(-0.5, 40., 0., 0.),
            );
            walls.panes[0][0] = Vec4::new(-30., 0., 30., 40.);
            let ray = Vec3::new(0., 0.1, -1.).normalize();
            facade_mirror(Vec3::ZERO, ray, 0.055, &walls, Vec3::ONE).1
        };
        assert!(mirrored(4.).max_element() > 0.99);
        let fading = mirrored(13.5).max_element();
        assert!(fading > 0. && fading < 0.9, "{fading}");
        for distance in [18., 20., 40.] {
            assert_eq!(mirrored(distance), Vec3::ZERO, "{distance}");
        }
    }

    #[test]
    fn packed_panes_stay_with_their_own_wall() {
        let bundle = elnath_worldgen::generate(RegionId {
            seed: 42,
            x: 0,
            z: 0,
        })
        .unwrap();
        let house = Valley::new(&bundle.region).houses[0].clone();
        // Out of distance order, so ranking has to move panes with their walls.
        let many: Vec<Building> = (0..20)
            .rev()
            .map(|i| {
                let mut b = house.clone();
                b.base.0[0] = i * 10_000;
                b
            })
            .collect();
        for buildings in [&many[..], &many[16..]] {
            let packed = pack_wall_blockers(buildings, Some(Vec2::ZERO));
            for i in 0..packed.count as usize {
                let (xz, pane) = (packed.xz[i], packed.panes[i][0]);
                assert!(pane.x > xz.x && pane.z < xz.z, "{i}: {pane} outside {xz}");
                let lintel = pane.w - packed.y[i].x;
                assert!(lintel > 1. && lintel < 3.5, "{lintel}");
            }
        }
    }

    #[test]
    fn mirrored_house_shader_matches_rust() {
        let shader = include_str!("masonry.wesl");
        // The shader rounds a few of the kit's ratios.
        for (name, rust) in [
            ("FACADE_FADE_M", &FACADE_FADE_M[..]),
            ("FACADE_ROUGH_FADE", &FACADE_ROUGH_FADE),
            ("FACADE_EDGE_M", &[FACADE_EDGE_M]),
            ("FACADE_SPREAD", &[FACADE_SPREAD]),
            ("FACADE_FOOT_M", &[FACADE_FOOT_M]),
            ("FACADE_FOOT_SHADE", &[FACADE_FOOT_SHADE]),
            ("FACADE_PLASTER", &FACADE_PLASTER.to_array()),
            ("FACADE_BRICK", &FACADE_BRICK.to_array()),
            ("FACADE_SLATE", &FACADE_SLATE.to_array()),
            ("FACADE_SOFFIT", &FACADE_SOFFIT.to_array()),
            ("FACADE_GABLE", &FACADE_GABLE.to_array()),
            ("FACADE_DOOR", &FACADE_DOOR.to_array()),
            ("FACADE_WOOD", &FACADE_WOOD.to_array()),
            ("FACADE_STONE", &FACADE_STONE.to_array()),
            ("FACADE_IRON", &FACADE_IRON.to_array()),
            ("PANE_GLOW_CAP", &[PANE_GLOW_CAP]),
            ("FACADE_FOOTING_M", &[WALL_FOOTING_M]),
            ("FACADE_EAVE_M", &[facade::EAVE_M]),
            ("FACADE_ROOF_LOWER", &FACADE_ROOF_LOWER.to_array()),
            ("FACADE_ROOF_UPPER", &FACADE_ROOF_UPPER.to_array()),
            ("FACADE_DOOR_RECT", &FACADE_DOOR_RECT.to_array()),
            ("FACADE_FANLIGHT_RECT", &FACADE_FANLIGHT_RECT.to_array()),
            ("FACADE_LAMP_RECT", &FACADE_LAMP_RECT.to_array()),
            ("FACADE_LAMP_M", &[FACADE_LAMP_M]),
            ("FACADE_ORIEL", &FACADE_ORIEL.to_array()),
            ("FACADE_ORIEL_SPAN", &FACADE_ORIEL_SPAN.to_array()),
            ("FACADE_ORIEL_GLASS", &FACADE_ORIEL_GLASS.to_array()),
            ("FACADE_DECK_M", &[FACADE_DECK_M]),
            ("FACADE_DECK_RECT", &FACADE_DECK_RECT.to_array()),
            ("FACADE_RAIL_RECT", &FACADE_RAIL_RECT.to_array()),
            ("FACADE_RAIL_M", &[FACADE_RAIL_M]),
            ("FACADE_RAIL_COVER", &[FACADE_RAIL_COVER]),
        ] {
            let found = shader_numbers(name);
            assert_eq!(found.len(), rust.len(), "{name}");
            for (a, b) in found.iter().zip(rust) {
                assert!((a - b).abs() < 2e-6, "{name}: {found:?} {rust:?}");
            }
        }
        // Each function of the mirror keeps the terms that its CPU copy has.
        let body = |name: &str| {
            let (_, body) = shader.split_once(&format!("\nfn {name}(")).unwrap();
            body.split_once("\n}\n").unwrap().0
        };
        for (name, terms) in [
            (
                "facade_blur",
                &["return FACADE_EDGE_M + FACADE_SPREAD * rough * rough * travel;"][..],
            ),
            (
                "box_cover",
                &[
                    "let span = max(min(at + half_m, rect.zw) - max(at - half_m, rect.xy), vec2<f32>(0.0));",
                    "let share = span / (2.0 * half_m);",
                    "return share.x * share.y;",
                ],
            ),
            (
                "pane_cover",
                &[
                    "cover += box_cover(at, half_m, masonry.pane_rects[b][i]);",
                    "return min(cover, 1.0);",
                ],
            ),
            (
                "part_cover",
                &[
                    "return smoothstep(0.0, facade_blur(rough, enter), inset)",
                    "* (1.0 - smoothstep(FACADE_FADE_M.x, FACADE_FADE_M.y, enter));",
                ],
            ),
            (
                "with_part",
                &[
                    "next.cover = max(hit.cover, cover);",
                    "if cover > 0.0 && enter < hit.enter {",
                ],
            ),
            (
                "with_roof_prism",
                &[
                    "slab_interval(v.x + u.x, v.y + u.y, -1.0, 1.0)",
                    "slab_interval(v.x - u.x, v.y - u.y, -1.0, 1.0)",
                    "slab_interval(v.x, v.y, 0.0, 1.0)",
                    "slab_interval(at.z, ray.z, -size.z, size.z)",
                    "let slope = (1.0 - inner.y / size.y - abs(inner.x) / size.x) / length(1.0 / size.xy);",
                    "let inset = min(slope, size.z - abs(inner.z));",
                    "if enter <= ends.x {",
                    "} else if enter <= rise.x {",
                ],
            ),
            (
                "with_roof",
                &[
                    "let reach = 0.5 * (b_xz.zw - b_xz.xy) + FACADE_EAVE_M;",
                    "let soffit_m = -at.y / max(ray.y, 1e-6);",
                    "let under = reach - abs(at.xz + ray.xz * soffit_m);",
                    "let inset = min(under.x, under.y) * ray.y;",
                    "let size = vec2<f32>(2.0 * reach.x, b_y.w - b_y.y);",
                    "vec3<f32>(size * FACADE_ROOF_LOWER, reach.y)",
                    "vec3<f32>(size * FACADE_ROOF_UPPER, reach.y)",
                ],
            ),
            (
                "oriel_x",
                &["return b_xz.x + b_xz.z - 0.5 * (plain.x + plain.z);"],
            ),
            (
                "with_oriel",
                &[
                    "let cant = FACADE_ORIEL.y * vec2<f32>(at.z, ray.z);",
                    "slab_interval(cant.x + at.x, cant.y + ray.x, -FACADE_ORIEL.x, FACADE_ORIEL.x)",
                    "slab_interval(cant.x - at.x, cant.y - ray.x, -FACADE_ORIEL.x, FACADE_ORIEL.x)",
                    "slab_interval(at.z, ray.z, 0.0, FACADE_ORIEL.z)",
                    "let top = b_y.y - b_y.x - FACADE_FOOTING_M - FACADE_ORIEL_SPAN.y;",
                    "slab_interval(at.y, ray.y, FACADE_ORIEL_SPAN.x, top)",
                    "let inset = min(side, FACADE_ORIEL.z - inner.z);",
                ],
            ),
            (
                "house_hit",
                &[
                    "let roofed = b_y.w > b_y.y;",
                    "slab_interval(origin.x, ray.x, b_xz.x, b_xz.z)",
                    "slab_interval(origin.y, ray.y, b_y.x, b_y.y)",
                    "slab_interval(origin.z, ray.z, b_xz.y, b_xz.w)",
                    "let enter = max(ix.x, max(iy.x, iz.x));",
                    "let leave = min(ix.y, min(iy.y, iz.y));",
                    "if enter > 0.0 && leave > enter {",
                    "let inner = origin + ray * (0.5 * (enter + leave));",
                    "let side = min(inner.xz - b_xz.xy, b_xz.zw - inner.xz);",
                    "let inset = min(min(side.x, side.y), select(b_y.y - inner.y, side.x, roofed));",
                    "let front = ray.z < 0.0 && enter <= iz.x;",
                    "if plain.z > plain.x {",
                ],
            ),
            (
                "house_look",
                &[
                    "select(FACADE_PLASTER, FACADE_BRICK, origin.y + ray.y * hit.enter < b_y.z)",
                    "tint = mix(tint, FACADE_DOOR, box_cover(at.xy, blur, FACADE_DOOR_RECT));",
                    "+ box_cover(at.xy, blur, FACADE_FANLIGHT_RECT);",
                    "tint = FACADE_SOFFIT * FACADE_FOOT_SHADE;",
                    "tint *= mix(FACADE_FOOT_SHADE, 1.0, smoothstep(0.0, FACADE_FOOT_M, ray.y * hit.enter));",
                    "let rail_m = (FACADE_RAIL_M - local.z) / outward;",
                    "let deck_m = (FACADE_DECK_M - local.y) / max(ray.y, 1e-6);",
                    "let rail = FACADE_RAIL_COVER * step(0.0, rail_m) * step(rail_m, hit.enter)",
                    "let deck = step(0.0, deck_m) * step(deck_m, hit.enter)",
                    "tint = mix(mix(tint, FACADE_IRON, rail), FACADE_STONE * FACADE_FOOT_SHADE, deck);",
                    "lit *= (1.0 - rail) * (1.0 - deck);",
                    "let lamp_m = (FACADE_LAMP_M - local.z) / outward;",
                    "lit = mix(lit, 1.0, lamp);",
                    "return HouseLook(vec4<f32>(tint, 1.0) * hit.cover, lit * hit.cover);",
                ],
            ),
            (
                "facade_mirror",
                &[
                    "let count = min(masonry.blocker_meta.x, MAX_WALL_BLOCKERS);",
                    "let reach = FACADE_FADE_M.y + 1.5 * FACADE_EAVE_M;",
                    "max(max(b_xz.xy - origin.xz, origin.xz - b_xz.zw), vec2<f32>(0.0))",
                    "if gap2 <= 0.0 {",
                    "if gap2 >= reach * reach {",
                    "if hit.cover <= 0.0 || hit.enter >= far.enter {",
                    "if hit.enter < near.enter {",
                    "let walls = front.body + back.body * (1.0 - front.body.a);",
                    "let lit = front.lit + back.lit * (1.0 - front.body.a);",
                    "return Mirrored(walls, emission * (min(PANE_GLOW_CAP / peak, 1.0) * lit));",
                ],
            ),
        ] {
            for term in terms {
                assert_eq!(body(name).matches(term).count(), 1, "{name}: {term}");
            }
        }
        let (_, search) = shader.split_once("\nfn facade_blur(").unwrap();
        let (search, rest) = search.split_once("\nfn facade_mirror(").unwrap();
        let (mirror, rest) = rest.split_once("\n}\n").unwrap();
        // The search reads the packed walls only: no lights, textures or derivatives.
        for term in ["clustered", "lights", "textureSample", "dpdx", "dpdy"] {
            assert!(!search.contains(term) && !mirror.contains(term), "{term}");
        }
        for term in [
            "let polish = near_cobble * puddle * smoothstep(0.0, 0.05, ray.y)",
            "* (1.0 - smoothstep(FACADE_ROUGH_FADE.x, FACADE_ROUGH_FADE.y, rough));",
            "let seen = facade_mirror(p, ray, rough);",
            "houses = seen.walls * polish;",
            "panes = seen.glow * polish;",
            "open *= 1.0 - houses.a;",
        ] {
            assert_eq!(rest.matches(term).count(), 1, "{term}");
        }
        let lit = "lit += panes * env_brdf * mix(orm_occlusion, 1.0, 0.75 * puddle);";
        assert_eq!(rest.matches(lit).count(), 1);
        // Houses take the sheet's occlusion, never the screen-space one.
        let (_, mirrored) = rest.split_once("if houses.a > 0.0 {").unwrap();
        let mirrored = mirrored.split_once('}').unwrap().0;
        assert!(mirrored.contains("mix(orm_occlusion, 1.0, 0.75 * puddle)"));
        assert!(!mirrored.contains("shelter") && !mirrored.contains("diffuse_occlusion"));
    }

    #[test]
    fn cobble_ne_diagonal_uv_gradients_stay_continuous() {
        let plaza = Vec4::new(0., 0., 0., 2.4);
        let period = cobble_plaza_tiles(plaza.w) * COBBLE_TILE_M;
        let h = 1. / 64.;
        // One pixel quad at `rel`, on a slab whose tangent runs along `tangent`.
        let quad = |rel: Vec2, tangent: Vec4| {
            [Vec2::ZERO, Vec2::X, Vec2::Y, Vec2::ONE]
                .map(|corner| align_cobble_uv(rel + corner * h, Vec2::ZERO, tangent, plaza).0)
        };
        let gradients = |u: [f32; 4], v: [f32; 4]| {
            [u[1] - u[0], u[2] - u[0], v[1] - v[0], v[2] - v[0]].map(|d| d / h)
        };
        let seamless = |q: [Vec2; 4]| gradients(unbroken_u(q.map(|p| p.x), period), q.map(|p| p.y));
        let along_x = Vec4::new(1., 0., 0., 1.);

        let below = seamless(quad(Vec2::new(1., -1. - 1e-4), along_x));
        let above = seamless(quad(Vec2::new(1., -1. + 1e-4), along_x));
        for (a, b) in below.into_iter().zip(above) {
            assert!((a - b).abs() < 1e-3, "{below:?} {above:?}");
        }

        // The quad on the diagonal tears without the second copy of U.
        let torn = quad(Vec2::new(1. - h * 0.5, -1.), along_x);
        let raw = gradients(torn.map(|p| p.x), torn.map(|p| p.y));
        assert!(raw[0].abs() > 100., "{raw:?}");
        let fixed = unbroken_u(torn.map(|p| p.x), period);
        for (a, b) in fixed.into_iter().zip(torn) {
            let tiles = (a - b.x) / COBBLE_TILE_M;
            assert!((tiles - tiles.round()).abs() < 1e-5, "{a} {b}");
        }

        // All four diagonals, then both kinds of road handoff on all four sides.
        let edge = plaza.w + COBBLE_SEAM_EPS_M - h * 0.5;
        let along_z = Vec4::new(0., 0., 1., 1.);
        let mut spots = Vec::new();
        for corner in [
            Vec2::ONE,
            Vec2::new(-1., 1.),
            -Vec2::ONE,
            Vec2::new(1., -1.),
        ] {
            for radius in [0.5, 1., 2.3] {
                spots.push((corner * radius - Vec2::splat(h * 0.5), along_x));
            }
        }
        for across in [-1., -h * 0.5, 1.] {
            spots.extend([
                (Vec2::new(edge, across), along_z),
                (Vec2::new(-edge - h, across), along_z),
                (Vec2::new(across, edge), along_x),
                (Vec2::new(across, -edge - h), along_x),
            ]);
        }
        for (rel, tangent) in spots {
            let found = seamless(quad(rel, tangent));
            assert!(found.iter().all(|d| d.abs() < 6.), "rel={rel} {found:?}");
        }

        let shader = include_str!("masonry.wesl");
        for snippet in [
            "let shifted = select(u, u + period, u < 0.375 * period);",
            "let use_shifted = fwidthCoarse(shifted) < fwidthCoarse(u) - 0.5 * period;",
            "aligned.uv = vec2<f32>(unbroken_u(cobble.uv.x, period), cobble.uv.y);",
        ] {
            assert!(shader.contains(snippet), "{snippet}");
        }
    }

    #[test]
    fn lamp_skip_waits_until_the_whole_lamp_sphere_is_behind() {
        const RADIUS_M: f32 = 0.24;
        let skipped = |n: Vec3, delta: Vec3| {
            n.dot(delta) <= -RADIUS_M && 0.22 + 0.78 * n.dot(delta.normalize()) <= 0.
        };
        // Bevy's representative point for the specular lobe of a sphere light.
        let specular_n_dot_l = |n: Vec3, r: Vec3, delta: Vec3| {
            let to_ray = delta.dot(r).max(0.) * r - delta;
            let closest = delta + to_ray * (RADIUS_M / to_ray.length()).min(1.);
            n.dot(closest.normalize())
        };

        // A near lamp below the tangent whose sphere still reaches above it.
        let (n, delta) = (Vec3::Y, Vec3::new(0.4, -0.15, 0.));
        assert!(0.22 + 0.78 * n.dot(delta.normalize()) < 0.);
        assert!(specular_n_dot_l(n, Vec3::new(0.866, 0.5, 0.), delta) > 0.2);
        assert!(!skipped(n, delta));

        for delta in [Vec3::new(0.4, -0.3, 0.), Vec3::new(1., -2., 0.5), -Vec3::Y] {
            assert!(skipped(n, delta), "{delta}");
            for step in 0..64 {
                let r = Vec2::from_angle(step as f32 * std::f32::consts::TAU / 64.);
                let found = specular_n_dot_l(n, r.extend(0.), delta);
                assert!(found <= 0., "{delta} {r} {found}");
            }
        }

        assert!(
            include_str!("masonry.wesl").contains("if dot(n, delta) <= -lamp.position_radius.w")
        );
    }

    #[test]
    fn rings_vanish_at_center_and_border_and_wrap_time() {
        const RING_WRAP_S: f32 = 3600.;
        let wrap_time = |time: f32| time - (time / RING_WRAP_S).floor() * RING_WRAP_S;
        // One drop's ring at `reach` cells from its centre, mirroring `rings`.
        let ring = |reach: f32, age: f32| {
            let front = reach - 0.3 * age;
            let envelope = smoothstep_f32(0., 0.08, age) * (1. - age) * (1. - age);
            let window = smoothstep_f32(0., 0.04, reach) * (1. - smoothstep_f32(0.24, 0.30, reach));
            (front * 60.).sin() * (-900. * front * front).exp() * envelope * window
        };
        let mut peak = 0_f32;
        for step in 0..=100 {
            let age = step as f32 / 100.;
            for reach in [0., 0.30, 0.5, 1.] {
                assert_eq!(ring(reach, age), 0., "reach={reach} age={age}");
            }
            assert!(ring(1e-3, age).abs() < 0.01 && ring(0.2999, age).abs() < 1e-3);
            peak = peak.max(ring(0.15, age).abs());
        }
        assert!(peak > 0.2, "{peak}");

        assert_eq!(wrap_time(0.), 0.);
        assert_eq!(wrap_time(RING_WRAP_S), 0.);
        assert_eq!(wrap_time(RING_WRAP_S * 1000. + 0.5), 0.5);
        assert!((0. ..RING_WRAP_S).contains(&wrap_time(1e7)));

        let shader = include_str!("gleam.wgsl");
        for snippet in [
            "const RING_WRAP_S = 3600.0;",
            "return time - floor(time / RING_WRAP_S) * RING_WRAP_S;",
            "let beat = wrap_time(time) * (0.9 + 0.5 * seed) + seed * 7.0;",
            "let window = smoothstep(0.0, 0.04, reach) * (1.0 - smoothstep(0.24, 0.30, reach));",
            "let ring = sin(front * 60.0) * exp(-900.0 * front * front) * envelope * window;",
        ] {
            assert!(shader.contains(snippet), "{snippet}");
        }
    }

    #[test]
    fn nocturne_follows_render_style_mode() {
        use RenderStyleMode::{Endfield, Hybrid, Zzz};
        let mut app = App::new();
        app.init_resource::<Assets<Masonry>>()
            .add_systems(Update, soak);
        let stone = app
            .world_mut()
            .resource_mut::<Assets<Masonry>>()
            .add(Stuff::Stone.material());
        for time in [TimeOfDay::Dusk, TimeOfDay::Night] {
            let clock = WorldClock {
                time,
                ..WorldClock::at(42, 0)
            };
            app.insert_resource(Shade::from(clock));
            for style in [Hybrid, Endfield, Hybrid, Zzz] {
                app.insert_resource(style);
                app.update();
                let materials = app.world().resource::<Assets<Masonry>>();
                let found = materials.get(&stone).unwrap().extension.nocturne;
                assert_eq!(found > 0., style == Hybrid, "{time:?} {style:?} {found}");
            }
        }
    }

    #[test]
    fn pane_glow_fade_touches_only_cobble_with_zero_allocs() {
        #[derive(Resource, Default)]
        struct Meter {
            before: u64,
            allocs: u64,
        }
        #[derive(Resource, Default)]
        struct Touched(Vec<AssetId<Masonry>>);

        let mut app = App::new();
        app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
            .init_asset::<Masonry>()
            .init_resource::<Meter>()
            .init_resource::<Touched>()
            .insert_resource(Shade::from(WorldClock::at(42, 0)))
            .insert_resource(PaneGlow(Vec3::ZERO))
            .edit_schedule(Update, |s| {
                s.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
            })
            .add_systems(
                Update,
                (
                    |mut meter: ResMut<Meter>| meter.before = crate::heap::count(),
                    soak,
                    |mut meter: ResMut<Meter>| meter.allocs += crate::heap::count() - meter.before,
                )
                    .chain(),
            )
            .add_systems(
                Last,
                |mut events: MessageReader<AssetEvent<Masonry>>, mut touched: ResMut<Touched>| {
                    for event in events.read() {
                        if let AssetEvent::Modified { id } = event {
                            touched.0.push(*id);
                        }
                    }
                },
            );
        let [cobble, brick, stone] = {
            let mut materials = app.world_mut().resource_mut::<Assets<Masonry>>();
            [Stuff::Cobble, Stuff::Brick, Stuff::Stone].map(|stuff| materials.add(stuff.material()))
        };

        // The first frames grow the scratch buffer and Bevy's event queues.
        for frame in 1..=32 {
            if frame == 8 {
                app.world_mut().resource_mut::<Meter>().allocs = 0;
            }
            app.world_mut().resource_mut::<PaneGlow>().0 = Vec3::splat(frame as f32 / 32.);
            app.update();
        }
        assert_eq!(app.world().resource::<Meter>().allocs, 0);

        app.world_mut().resource_mut::<Touched>().0.clear();
        app.world_mut().resource_mut::<PaneGlow>().0 = Vec3::new(3.2, 1.08, 0.15);
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(app.world().resource::<Touched>().0, [cobble.id()]);
        let materials = app.world().resource::<Assets<Masonry>>();
        let glow = |handle| materials.get(handle).unwrap().extension.pane_glow;
        assert_eq!(glow(&cobble), Vec4::new(3.2, 1.08, 0.15, 0.));
        assert_eq!(glow(&brick), Vec4::ZERO);
        assert_eq!(glow(&stone), Vec4::ZERO);
    }
}
