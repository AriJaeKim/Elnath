//! Distant trees as flat cards. Both species are drawn from 64 directions at
//! startup, and the shader blends the three drawings nearest the camera.
use crate::{
    atmosphere::Air,
    garden::{self, TreeSite},
    paint::{LEAF_CUT, coverage_scale},
};
use bevy::{
    asset::{RenderAssetUsages, uuid_handle},
    camera::primitives::Aabb,
    image::ImageSampler,
    mesh::{Indices, MeshVertexBufferLayoutRef, PrimitiveTopology, VertexAttributeValues},
    pbr::{MaterialPipeline, MaterialPipelineKey},
    prelude::*,
    render::render_resource::{
        AsBindGroup, Extent3d, RenderPipelineDescriptor, SpecializedMeshPipelineError,
        TextureDimension, TextureFormat,
    },
    shader::ShaderRef,
};
use std::sync::OnceLock;

const SHADER: Handle<Shader> = uuid_handle!("9a51d1b0-3f0e-4c58-9d0b-6a0c5be0d6f4");

/// Frames along each side of a species' sheet.
const GRID: usize = 8;
const FRAME_PX: usize = 64;
/// 64, 32, 16 and 8 px frames.
const MIPS: usize = 4;
const SPECIES: usize = 2;
/// Samples per texel along each axis.
const SAMPLES: usize = 2;
/// The bounding sphere fills this much of a frame. The clear border left over
/// is half a texel wide in the smallest mip.
const FILL: f32 = 0.875;
/// Leaf values are lit relative to this one. See `leaf_light` in world.wgsl.
const NEUTRAL_LEAF: f32 = 0.46;
const LEAF_PX: u32 = 64;

/// The upper hemisphere folded onto a square, one direction per frame. Points
/// from the tree to the camera.
fn direction(column: usize, row: usize) -> Vec3 {
    let e = Vec2::new(column as f32, row as f32) / (GRID - 1) as f32 * 2. - 1.;
    let (x, z) = ((e.x + e.y) * 0.5, (e.x - e.y) * 0.5);
    Vec3::new(x, 1. - x.abs() - z.abs(), z).normalize()
}

/// Horizontal and vertical axes of a frame. Every frame leans on the horizon,
/// so `d` is never vertical.
fn axes(d: Vec3) -> [Vec3; 2] {
    let right = Vec3::Y.cross(d).normalize();
    [right, d.cross(right)]
}

/// Bounding sphere on the trunk's axis, in metres at scale 1.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Volume {
    centre_m: f32,
    radius_m: f32,
}

impl Volume {
    fn around(points: impl Iterator<Item = Vec3> + Clone) -> Self {
        let (low, high) = points.clone().fold((f32::MAX, f32::MIN), |(lo, hi), p| {
            (lo.min(p.y), hi.max(p.y))
        });
        let centre_m = (low + high) * 0.5;
        let reach = points
            .map(|p| p.distance(Vec3::Y * centre_m))
            .fold(0., f32::max);
        Self {
            centre_m,
            radius_m: reach / FILL,
        }
    }
}

/// Everything but coverage is premultiplied by it, so empty texels stay neutral
/// when the GPU filters across an outline.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Texel {
    rgb: Vec3,
    cover: f32,
    normal: Vec3,
    leaf: f32,
}

impl Texel {
    fn scale_coverage(&mut self, scale: f32) {
        if self.cover == 0. {
            return;
        }
        // After saturation the gain can be smaller than the requested scale.
        let cover = (self.cover * scale).min(1.);
        let gain = cover / self.cover;
        self.cover = cover;
        self.rgb *= gain;
        self.normal *= gain;
        self.leaf *= gain;
    }
}

/// Halves a square picture by averaging blocks of four.
fn halve(texels: &[Texel], side: usize) -> Vec<Texel> {
    let half = side / 2;
    (0..half * half)
        .map(|i| {
            let (x, y) = (i % half * 2, i / half * 2);
            let mut mean = Texel::default();
            for k in [0, 1, side, side + 1] {
                let texel = texels[y * side + x + k];
                mean.rgb += texel.rgb * 0.25;
                mean.cover += texel.cover * 0.25;
                mean.normal += texel.normal * 0.25;
                mean.leaf += texel.leaf * 0.25;
            }
            mean
        })
        .collect()
}

struct Corner {
    at: Vec3,
    normal: Vec3,
    tint: Vec3,
    uv: Vec2,
}

fn corners(mesh: &Mesh) -> Vec<Corner> {
    let vectors = |attribute| {
        mesh.attribute(attribute)
            .and_then(VertexAttributeValues::as_float3)
            .expect("tree meshes carry positions and normals")
    };
    let Some(VertexAttributeValues::Float32x4(tints)) = mesh.attribute(Mesh::ATTRIBUTE_COLOR)
    else {
        panic!("tree meshes carry colours")
    };
    let uvs = match mesh.attribute(Mesh::ATTRIBUTE_UV_0) {
        Some(VertexAttributeValues::Float32x2(uvs)) => Some(uvs),
        _ => None,
    };
    vectors(Mesh::ATTRIBUTE_POSITION)
        .iter()
        .zip(vectors(Mesh::ATTRIBUTE_NORMAL))
        .zip(tints)
        .enumerate()
        .map(|(i, ((&at, &normal), &[r, g, b, _]))| Corner {
            at: at.into(),
            normal: normal.into(),
            tint: Vec3::new(r, g, b),
            uv: uvs.map_or(Vec2::ZERO, |uvs| uvs[i].into()),
        })
        .collect()
}

/// Linear texels of a painted sheet, shrunk the way its mip chain is.
fn painted(bytes: &[u8], side: u32) -> Vec<Vec4> {
    let image = image::load_from_memory(bytes).unwrap().into_rgba8();
    image::imageops::resize(&image, side, side, image::imageops::FilterType::Triangle)
        .pixels()
        .map(|p| {
            let [r, g, b, a] = p.0;
            LinearRgba::from(Srgba::rgba_u8(r, g, b, a)).to_vec4()
        })
        .collect()
}

/// Orthographic painter with a depth buffer, `side` samples square.
struct Easel {
    side: usize,
    depth: Vec<f32>,
    texels: Vec<Texel>,
}

impl Easel {
    fn new(side: usize) -> Self {
        Self {
            side,
            depth: vec![f32::MIN; side * side],
            texels: vec![Texel::default(); side * side],
        }
    }

    /// Paints both faces of every triangle, as the tree materials do.
    /// `pigment` gives the painted colour and leaf value, or None where a leaf is
    /// cut away.
    fn paint(
        &mut self,
        corners: &[Corner],
        d: Vec3,
        volume: Volume,
        pigment: impl Fn(Vec2) -> Option<(Vec3, f32)>,
    ) {
        let [right, up] = axes(d);
        let side = self.side as f32;
        for triangle in corners.as_chunks::<3>().0 {
            let points = triangle.each_ref().map(|corner| {
                let p = (corner.at - Vec3::Y * volume.centre_m) / volume.radius_m;
                Vec3::new(
                    (p.dot(right) * 0.5 + 0.5) * side,
                    (0.5 - p.dot(up) * 0.5) * side,
                    p.dot(d),
                )
            });
            let [a, b, c] = points.map(|p| p.xy());
            let area = (b - a).perp_dot(c - a);
            if area.abs() < 1e-9 {
                continue;
            }
            let low = a.min(b).min(c).floor().max(Vec2::ZERO).as_usizevec2();
            let high = a.max(b).max(c).ceil().min(Vec2::splat(side)).as_usizevec2();
            for y in low.y..high.y {
                for x in low.x..high.x {
                    let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                    let v = (p - a).perp_dot(c - a) / area;
                    let w = (b - a).perp_dot(p - a) / area;
                    let u = 1. - v - w;
                    if u < 0. || v < 0. || w < 0. {
                        continue;
                    }
                    let depth = u * points[0].z + v * points[1].z + w * points[2].z;
                    let i = y * self.side + x;
                    if depth <= self.depth[i] {
                        continue;
                    }
                    let [ca, cb, cc] = triangle.each_ref();
                    let Some((pigment, leaf)) = pigment(ca.uv * u + cb.uv * v + cc.uv * w) else {
                        continue;
                    };
                    self.depth[i] = depth;
                    self.texels[i] = Texel {
                        rgb: pigment * (ca.tint * u + cb.tint * v + cc.tint * w),
                        cover: 1.,
                        normal: (ca.normal * u + cb.normal * v + cc.normal * w).normalize_or(d),
                        leaf,
                    };
                }
            }
        }
    }
}

struct Sheets {
    pigment: Image,
    normal: Image,
    volumes: [Volume; SPECIES],
}

/// Draws both species from every direction. The same meshes give the same bytes.
fn bake() -> Sheets {
    let leaves = painted(
        include_bytes!("../../../assets/textures/leaves.png"),
        LEAF_PX,
    );
    let leaf = |uv: Vec2| {
        let [x, y] = (uv * LEAF_PX as f32)
            .to_array()
            .map(|v| (v as usize).min(LEAF_PX as usize - 1));
        leaves[y * LEAF_PX as usize + x]
    };
    // Bark grain is far below a texel. Its mean colour stands in for the sheet.
    let timber = painted(include_bytes!("../../../assets/textures/timber.png"), 1)[0].truncate();

    let mut levels: [Vec<Texel>; MIPS] = std::array::from_fn(|mip| {
        let side = (GRID * FRAME_PX) >> mip;
        vec![Texel::default(); side * side * SPECIES]
    });
    let volumes = species_volumes();
    for evergreen in [false, true] {
        let (trunk, crown) = garden::tree(evergreen).still();
        let (trunk, crown) = (corners(&trunk), corners(&crown));
        let volume = volumes[usize::from(evergreen)];
        for row in 0..GRID {
            for column in 0..GRID {
                let d = direction(column, row);
                let mut easel = Easel::new(FRAME_PX * SAMPLES);
                easel.paint(&trunk, d, volume, |_| Some((timber, NEUTRAL_LEAF)));
                easel.paint(&crown, d, volume, |uv| {
                    let texel = leaf(uv);
                    (texel.w >= LEAF_CUT).then(|| (texel.truncate(), texel.y))
                });
                let mut side = easel.side;
                let mut picture = easel.texels;
                let mut reference = 0.;
                for (mip, level) in levels.iter_mut().enumerate() {
                    picture = halve(&picture, side);
                    side /= 2;
                    let scale = if mip == 0 {
                        reference = picture.iter().filter(|p| p.cover >= LEAF_CUT).count() as f32
                            / picture.len() as f32;
                        1.
                    } else {
                        coverage_scale(
                            reference,
                            picture.iter().map(|p| (p.cover * 255.).round() as u8),
                        )
                    };
                    let stride = ((GRID * FRAME_PX) >> mip) * SPECIES;
                    let left = (usize::from(evergreen) * GRID + column) * side;
                    for (y, line) in picture.chunks_exact(side).enumerate() {
                        let start = (row * side + y) * stride + left;
                        // Keep the next box filter independent of this mip's correction.
                        let output = &mut level[start..start + side];
                        output.copy_from_slice(line);
                        if scale != 1. {
                            for texel in output {
                                texel.scale_coverage(scale);
                            }
                        }
                    }
                }
            }
        }
    }

    let sheet = |format, encode: fn(&Texel) -> [u8; 4]| {
        let mut bytes = levels
            .iter()
            .map(|level| level.iter().flat_map(encode).collect::<Vec<u8>>());
        let mut image = Image::new(
            Extent3d {
                width: (GRID * FRAME_PX * SPECIES) as u32,
                height: (GRID * FRAME_PX) as u32,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            bytes.next().unwrap(),
            format,
            RenderAssetUsages::default(),
        );
        image.data.as_mut().unwrap().extend(bytes.flatten());
        image.texture_descriptor.mip_level_count = MIPS as u32;
        image.sampler = ImageSampler::linear();
        image
    };
    Sheets {
        pigment: sheet(TextureFormat::Rgba8UnormSrgb, |texel| {
            Color::from(LinearRgba::from_vec4(texel.rgb.extend(texel.cover)))
                .to_srgba()
                .to_u8_array()
        }),
        normal: sheet(TextureFormat::Rgba8Unorm, |texel| {
            (texel.normal * 0.5 + 0.5)
                .extend(texel.leaf)
                .to_array()
                .map(|v| (v.clamp(0., 1.) * 255.).round() as u8)
        }),
        volumes,
    }
}

/// All card vertices start at the tree's foot. The shader spreads them.
#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub(crate) struct Impostor {
    #[uniform(0)]
    volumes: [Vec4; SPECIES],
    // Kept current by horizon::match_sky.
    #[uniform(0)]
    pub(crate) air: Air,
    #[texture(1)]
    #[sampler(2)]
    pigment: Handle<Image>,
    #[texture(3)]
    normal: Handle<Image>,
}

impl Impostor {
    pub(crate) fn bake(images: &mut Assets<Image>) -> Self {
        let sheets = bake();
        Self {
            volumes: sheets
                .volumes
                .map(|v| Vec4::new(v.centre_m, v.radius_m, 0., 0.)),
            air: Air::NEUTRAL,
            pigment: images.add(sheets.pigment),
            normal: images.add(sheets.normal),
        }
    }
}

impl Material for Impostor {
    fn vertex_shader() -> ShaderRef {
        SHADER.into()
    }

    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Mask(LEAF_CUT)
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _: &MeshVertexBufferLayoutRef,
        _: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
}

pub(crate) fn register(app: &mut App) {
    let source = concat!(
        include_str!("impostor.wesl"),
        "\n",
        include_str!("mist.wgsl"),
        "\n",
        include_str!("fade.wgsl"),
        "\n",
        include_str!("world.wgsl")
    );
    app.world_mut()
        .resource_mut::<Assets<Shader>>()
        .insert(
            SHADER.id(),
            Shader::from_wesl(source, "elnath_impostor.wesl"),
        )
        .unwrap();
    app.add_plugins(MaterialPlugin::<Impostor>::default());
}

/// Bounding spheres of the deciduous and evergreen tree templates at scale 1.
fn species_volumes() -> [Volume; SPECIES] {
    static VOLUMES: OnceLock<[Volume; SPECIES]> = OnceLock::new();
    *VOLUMES.get_or_init(|| {
        [false, true].map(|evergreen| {
            let (trunk, crown) = garden::tree(evergreen).still();
            let (trunk, crown) = (corners(&trunk), corners(&crown));
            Volume::around(trunk.iter().chain(&crown).map(|corner| corner.at))
        })
    })
}

/// Local-space bounding box enclosing every billboard corner of `trees` from
/// any viewing direction. The original square still bounds both octagons.
pub(crate) fn cards_aabb(trees: &[(TreeSite, f32)]) -> Option<Aabb> {
    if trees.is_empty() {
        return None;
    }
    let volumes = species_volumes();
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for (site, _) in trees {
        let volume = volumes[usize::from(site.evergreen)];
        let scale = site.scale.abs();
        let radius = volume.radius_m * scale;
        let centre = site.at + Vec3::Y * (volume.centre_m * scale);
        // `right_of(d)` is horizontal and `up` is unit-length, so quad corners
        // `±right ± up` reach `sqrt(2) * radius` in XZ and `radius` in Y.
        let reach = Vec3::new(
            std::f32::consts::SQRT_2 * radius,
            radius,
            std::f32::consts::SQRT_2 * radius,
        );
        min = min.min(centre - reach);
        max = max.max(centre + reach);
    }
    Some(Aabb::from_min_max(min, max))
}

/// Counterclockwise in the shader's right/up basis. Keep the original radius
/// as the UV unit so trimming transparent corners never stretches a frame.
const fn octagon(half_width_px: f32, half_edge_px: f32) -> [[f32; 2]; 8] {
    let radius_px = FRAME_PX as f32 * 0.5;
    let a = half_width_px / radius_px;
    let b = half_edge_px / radius_px;
    [
        [-b, -a],
        [b, -a],
        [a, -b],
        [a, b],
        [b, a],
        [-b, a],
        [-a, b],
        [-a, -b],
    ]
}

// Precomputed from the union of all views, mirrored about both axes for
// camera turns. Max (|x| or |y|, |x| + |y|) in base texels is (25.5, 35)
// and (25, 32). Leave >= 1.5 texels beyond even the base texel edges.
// The atlas test checks the actual mesh against every bake and mip.
const OUTLINES: [[[f32; 2]; 8]; SPECIES] = [octagon(27.5, 11.), octagon(27., 11.)];
pub(crate) const CARD_VERTICES: usize = OUTLINES[0].len();

/// Every tree of a tile in one mesh, paired with an explicit local-space [`Aabb`]
/// wide enough for the vertex-shader billboard expansion so off-screen tiles
/// can be frustum-culled. Each tree comes with the camera distance, in metres,
/// under which a real one replaces its card. Zero keeps the card.
pub(crate) fn cards(trees: &[(TreeSite, f32)]) -> Option<(Mesh, Aabb)> {
    let bounds = cards_aabb(trees)?;
    let vertices = trees.len() * CARD_VERTICES;
    let mut feet = Vec::with_capacity(vertices);
    let mut corners = Vec::with_capacity(vertices);
    let mut poses = Vec::with_capacity(vertices);
    let mut kinds = Vec::with_capacity(vertices);
    let mut indices = Vec::with_capacity(trees.len() * (CARD_VERTICES - 2) * 3);
    for (site, near_m) in trees {
        let species = usize::from(site.evergreen);
        let base = feet.len() as u32;
        feet.extend([site.at.to_array(); CARD_VERTICES]);
        corners.extend(OUTLINES[species]);
        poses.extend([[site.scale, site.yaw]; CARD_VERTICES]);
        kinds.extend([[species as f32, *near_m, 0., 0.]; CARD_VERTICES]);
        for i in 1..CARD_VERTICES as u32 - 1 {
            indices.extend([base, base + i, base + i + 1]);
        }
    }
    let mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, feet)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, corners)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_1, poses)
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, kinds)
    .with_inserted_indices(Indices::U32(indices));
    Some((mesh, bounds))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_gain_preserves_premultiplied_channels_even_when_saturated() {
        let source = Texel {
            cover: 0.5,
            rgb: Vec3::new(0.25, 0.125, 0.375),
            normal: Vec3::NEG_Y * 0.5,
            leaf: 0.125,
        };
        for scale in [0.5, 1.5, 4.] {
            let mut pixel = source;
            pixel.scale_coverage(scale);
            assert_eq!(pixel.cover, (source.cover * scale).min(1.));
            assert_eq!(pixel.rgb / pixel.cover, source.rgb / source.cover);
            assert_eq!(pixel.normal / pixel.cover, source.normal / source.cover);
            assert_eq!(pixel.leaf / pixel.cover, source.leaf / source.cover);
        }
        let mut empty = Texel::default();
        empty.scale_coverage(4.);
        assert_eq!(empty, Texel::default());
    }

    /// The shader's inverse of [`direction`], in frames.
    fn coordinate(d: Vec3) -> Vec2 {
        let d = d / (d.x.abs() + d.y.abs() + d.z.abs());
        (Vec2::new(d.x + d.z, d.x - d.z) * 0.5 + 0.5) * (GRID - 1) as f32
    }

    #[test]
    fn hemi_octahedral_frames_round_trip() {
        let mut seen: Vec<Vec3> = vec![];
        for row in 0..GRID {
            for column in 0..GRID {
                let d = direction(column, row);
                assert!(d.is_normalized() && d.y >= -1e-6, "{d}");
                let back = coordinate(d);
                assert!(
                    back.distance(Vec2::new(column as f32, row as f32)) < 1e-4,
                    "{column},{row} came back as {back}"
                );
                assert!(seen.iter().all(|other| other.distance(d) > 0.05));
                seen.push(d);
                let [right, up] = axes(d);
                assert!(right.is_normalized() && up.is_normalized());
                assert!(right.y == 0. && up.y >= -1e-6);
                // A frame seen from its own direction is not mirrored.
                assert!(right.cross(up).distance(d) < 1e-5);
            }
        }
        assert_eq!(seen.len(), 64);
    }

    #[test]
    fn impostor_atlas_is_deterministic_and_nonempty() {
        let started = std::time::Instant::now();
        let sheets = bake();
        println!("baked in {:?}", started.elapsed());
        let again = bake();
        assert_eq!(sheets.pigment.data, again.pigment.data);
        assert_eq!(sheets.normal.data, again.normal.data);
        assert_eq!(sheets.volumes, again.volumes);
        for image in [&sheets.pigment, &sheets.normal] {
            assert_eq!(image.size(), UVec2::new(1024, 512));
            assert_eq!(image.texture_descriptor.mip_level_count, 4);
            let texels: usize = (0..4).map(|mip| (1024 >> mip) * (512 >> mip)).sum();
            assert_eq!(image.data.as_ref().unwrap().len(), texels * 4);
        }
        let pigment = sheets.pigment.data.as_ref().unwrap();
        let (mesh, _) = cards(&sample_trees()).unwrap();
        let Some(VertexAttributeValues::Float32x2(uvs)) = mesh.attribute(Mesh::ATTRIBUTE_UV_0)
        else {
            panic!("missing card coordinates");
        };
        let edges: [[_; CARD_VERTICES]; SPECIES] = std::array::from_fn(|species| {
            let outline = &uvs[species * CARD_VERTICES..];
            std::array::from_fn(|i| {
                let v = Vec2::from(outline[i]);
                let edge = Vec2::from(outline[(i + 1) % CARD_VERTICES]) - v;
                (v, edge.perp().normalize())
            })
        });
        let mut covered = [0; SPECIES];
        let mut nonzero_base = [0; SPECIES];
        let mut clearance = [f32::INFINITY; SPECIES];
        let cut = (LEAF_CUT * 255.) as u8;
        let mut reference = [0.; GRID * GRID * SPECIES];
        let mut start = 0;
        for mip in 0..MIPS {
            let side = FRAME_PX >> mip;
            let stride = side * GRID * SPECIES;
            let mut worst = 0.;
            let mut sum = 0.;
            for (frame, base) in reference.iter_mut().enumerate() {
                let (column, row) = (frame % (GRID * SPECIES), frame / (GRID * SPECIES));
                let alpha = |x: usize, y: usize| {
                    pigment[start + ((row * side + y) * stride + column * side + x) * 4 + 3]
                };
                let species = column / GRID;
                let mut solid = 0;
                for y in 0..side {
                    for x in 0..side {
                        let a = alpha(x, y);
                        if a > cut {
                            solid += 1;
                        } else if mip > 0 || a == 0 {
                            continue;
                        }
                        if mip == 0 {
                            nonzero_base[species] += 1;
                        }
                        let centre = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                        let p = (centre / side as f32 - 0.5) * Vec2::new(2., -2.);
                        for &(v, inward) in &edges[species] {
                            let distance = inward.dot(p - v) * (FRAME_PX as f32 * 0.5);
                            // Include the entire base texel square, even below cutoff.
                            let extent = if mip == 0 {
                                inward.abs().element_sum() * 0.5
                            } else {
                                0.
                            };
                            clearance[species] = clearance[species].min(distance - extent);
                            assert!(
                                distance - extent >= 1.5,
                                "mip {mip} frame {frame} at {x},{y}"
                            );
                        }
                    }
                }
                covered[species] += solid;
                let share = solid as f64 / (side * side) as f64;
                if mip == 0 {
                    *base = share;
                }
                let delta = (share - *base).abs() * 100.;
                sum += delta;
                worst = delta.max(worst);
                assert!(
                    delta <= if side == 8 { 5. } else { 2. },
                    "mip {mip} frame {frame} {delta} pp"
                );
                assert!(
                    (0.1..0.8).contains(&share),
                    "mip {mip} frame {frame} {share}"
                );
                // At 8px the border is only half a texel wide. Only
                // footprints with a real base sample may have alpha.
                let empty_at_base = |x: usize, y: usize| {
                    let size = 1 << mip;
                    let left = (column * side + x) * size;
                    let top = (row * side + y) * size;
                    (top..top + size).all(|v| {
                        (left..left + size)
                            .all(|u| pigment[(v * FRAME_PX * GRID * SPECIES + u) * 4 + 3] == 0)
                    })
                };
                for i in 0..side {
                    for [x, y] in [[i, 0], [i, side - 1], [0, i], [side - 1, i]] {
                        if side >= 16 || empty_at_base(x, y) {
                            assert_eq!(alpha(x, y), 0, "mip {mip} frame {frame} at {x},{y}");
                        }
                    }
                }
            }
            // Plain averaging can meet the per-frame limits yet leave a
            // systematic error across the smaller views.
            let mean = sum / reference.len() as f64;
            println!("atlas {side}px deviation (pp) mean {mean} max {worst}");
            assert!(mean <= 0.5, "mip {mip} mean error {mean} pp");
            start += stride * side * GRID * 4;
        }
        println!(
            "covered {covered:?}, nonzero base {nonzero_base:?}, min padding (px) {clearance:?}"
        );
    }

    fn sample_trees() -> [(TreeSite, f32); SPECIES] {
        let site = TreeSite {
            at: Vec3::new(3., 7., 11.),
            scale: 0.73,
            yaw: 2.,
            evergreen: false,
        };
        [
            (site, 0.),
            (
                TreeSite {
                    at: -site.at,
                    evergreen: true,
                    ..site
                },
                40.,
            ),
        ]
    }

    #[test]
    fn cards_carry_each_tree_once() {
        assert!(cards(&[]).is_none());
        let trees = sample_trees();
        let (mesh, bounds) = cards(&trees).unwrap();
        assert!(bounds.half_extents.min_element() > 0.);
        let (
            Some(VertexAttributeValues::Float32x3(feet)),
            Some(VertexAttributeValues::Float32x2(uvs)),
            Some(VertexAttributeValues::Float32x2(poses)),
            Some(VertexAttributeValues::Float32x4(kinds)),
        ) = (
            mesh.attribute(Mesh::ATTRIBUTE_POSITION),
            mesh.attribute(Mesh::ATTRIBUTE_UV_0),
            mesh.attribute(Mesh::ATTRIBUTE_UV_1),
            mesh.attribute(Mesh::ATTRIBUTE_COLOR),
        )
        else {
            panic!("missing card attributes");
        };
        assert_eq!(mesh.count_vertices(), trees.len() * CARD_VERTICES);
        for (species, (site, near)) in trees.into_iter().enumerate() {
            let base = species * CARD_VERTICES;
            for i in base..base + CARD_VERTICES {
                assert_eq!(feet[i], site.at.to_array());
                assert_eq!(poses[i], [site.scale, site.yaw]);
                assert_eq!(kinds[i], [species as f32, near, 0., 0.]);
                assert!(uvs[i].iter().all(|v| (-1.0..=1.0).contains(v)));
            }
        }
    }

    #[test]
    fn tight_cards_preserve_frame_uvs_and_face_the_eye() {
        let (mesh, _) = cards(&sample_trees()).unwrap();
        let Some(VertexAttributeValues::Float32x2(uvs)) = mesh.attribute(Mesh::ATTRIBUTE_UV_0)
        else {
            panic!("missing card coordinates");
        };
        let mut indices = mesh.indices().unwrap().iter();
        for species in 0..SPECIES {
            let base = species * CARD_VERTICES;
            let mut area = 0.;
            for i in 1..CARD_VERTICES - 1 {
                let triangle = [base, base + i, base + i + 1];
                assert_eq!(std::array::from_fn(|_| indices.next().unwrap()), triangle);
                let [a, b, c] = triangle.map(|j| Vec2::from(uvs[j]));
                // The original card occupies [-1,1]², with area four.
                area += (b - a).perp_dot(c - a) / 8.;
                for row in 0..GRID {
                    for column in 0..GRID {
                        let eye = direction(column, row);
                        let [right, up] = axes(eye);
                        let [p, q, r] = [a, b, c].map(|uv| {
                            let point = right * uv.x + up * uv.y;
                            let frame = Vec2::new(point.dot(right), -point.dot(up)) * 0.5 + 0.5;
                            let expected = uv * Vec2::new(0.5, -0.5) + 0.5;
                            assert!(point.is_finite() && frame.distance(expected) < 1e-5);
                            point
                        });
                        assert!((q - p).cross(r - p).normalize().distance(eye) < 1e-5);
                    }
                }
            }
            println!(
                "species {species}: area {area}, reduction {}%",
                (1. - area) * 100.
            );
            assert!(area <= 0.61);
        }
        assert_eq!(indices.next(), None);
    }

    #[test]
    fn cards_aabb_encloses_billboard_corners_from_every_view_direction() {
        assert!(cards_aabb(&[]).is_none());
        let trees = [
            (
                TreeSite {
                    at: Vec3::new(12., 4., 18.),
                    scale: 0.85,
                    yaw: 0.7,
                    evergreen: false,
                },
                0.,
            ),
            (
                TreeSite {
                    at: Vec3::new(96., 11., 104.),
                    scale: 1.35,
                    yaw: 2.4,
                    evergreen: true,
                },
                40.,
            ),
        ];
        let aabb = cards_aabb(&trees).unwrap();
        let lo = Vec3::from(aabb.min()) - Vec3::splat(1e-4);
        let hi = Vec3::from(aabb.max()) + Vec3::splat(1e-4);
        let volumes = species_volumes();
        let corners = [
            Vec2::new(-1., -1.),
            Vec2::new(1., -1.),
            Vec2::new(1., 1.),
            Vec2::new(-1., 1.),
        ];
        for (site, _) in &trees {
            let volume = volumes[usize::from(site.evergreen)];
            let centre = site.at + Vec3::Y * (volume.centre_m * site.scale);
            let radius = volume.radius_m * site.scale;
            for row in 0..GRID {
                for column in 0..GRID {
                    let d = direction(column, row);
                    let [right, up] = axes(d);
                    for uv in corners {
                        let local = right * uv.x + up * uv.y;
                        let point = centre + Quat::from_rotation_y(site.yaw) * local * radius;
                        assert!(
                            point.cmpge(lo).all() && point.cmple(hi).all(),
                            "corner {point} outside Aabb [{lo}..{hi}]"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_card_fades_in_over_the_metres_its_tree_fades_out() {
        let fade_m = crate::horizon::TREE_FADE_M;
        let shader = include_str!("impostor.wesl");
        assert!(shader.contains(&format!("const TREE_FADE_M = {fade_m:.1};")));
        // Bevy measures the real tree's distance from the same point.
        assert!(shader.contains("distance(view.lod_view_world_position, pivot)"));
    }

    #[test]
    fn impostor_normal_eases_toward_the_camera_without_a_step() {
        let shader = include_str!("impostor.wesl");
        assert!(shader.contains("let trust = smoothstep(0.02, 0.2, length(bent));"));
        assert!(shader.contains("safe_normalize(mix(v, baked, trust), v)"));
        // The same curve: an empty texel's rounding residue gets no say, a
        // covered one full say, and no short step in length moves it far.
        let trust = |length: f32| {
            let t = ((length - 0.02) / 0.18).clamp(0., 1.);
            t * t * (3. - 2. * t)
        };
        let empty = Vec3::splat(128. / 255. * 2. - 1.).length();
        assert_eq!((trust(empty), trust(0.2), trust(1.)), (0., 1., 1.));
        for i in 0..1000 {
            let step = trust((i + 1) as f32 * 0.001) - trust(i as f32 * 0.001);
            assert!((0. ..0.01).contains(&step), "{i}: {step}");
        }
    }

    #[test]
    fn impostor_shader_discards_before_normal_lookup_without_redundant_fifth_fetch() {
        let shader = include_str!("impostor.wesl");
        let frag = shader
            .split("@fragment")
            .nth(1)
            .expect("impostor shader defines a fragment entry point");
        let dpdx_pos = frag.find("dpdx(uv)").expect("captures uv x-derivative");
        let dpdy_pos = frag.find("dpdy(uv)").expect("captures uv y-derivative");
        let discard_pos = frag.find("discard;").expect("alpha-tests and discards");
        let normals_pos = frag
            .find("textureSampleGrad(normals,")
            .expect("samples normals with explicit gradients");

        assert!(
            dpdx_pos < discard_pos && dpdy_pos < discard_pos,
            "derivatives must be computed in uniform control flow before discard"
        );
        assert!(
            discard_pos < normals_pos,
            "alpha discard must run before the normal texture fetch"
        );
        // Only the 3 blended pigment fetches remain; the redundant 5th sheet fetch is gone.
        assert_eq!(frag.matches("textureSample(").count(), 3);
        assert_eq!(frag.matches("textureSampleGrad(").count(), 1);
    }
}
