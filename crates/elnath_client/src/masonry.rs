//! Physically based stone, brick, plaster, slate, timber and metal. Bevy's
//! standard material supplies the maps, sun shadows, contact shadows and
//! ambient occlusion. `masonry.wesl` adds rain, sky reflection and lamp light.
use crate::{atmosphere::Air, paint, scenery::Shade};
use bevy::{
    asset::{uuid::Uuid, uuid_handle},
    math::Affine2,
    mesh::MeshVertexBufferLayoutRef,
    pbr::{ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline},
    prelude::*,
    render::render_resource::{
        AsBindGroup, RenderPipelineDescriptor, SpecializedMeshPipelineError,
    },
    shader::{ShaderDefVal, ShaderRef},
};

const MASONRY: Handle<Shader> = uuid_handle!("0b0c61d4-6a0c-4b43-9d6c-2f6a4f1f7c31");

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
}

impl MaterialExtension for Weathered {
    fn fragment_shader() -> ShaderRef {
        MASONRY.into()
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

static SHEETS: [Sheet; 5] = [
    sheet!("cobble", [0.058, 0.059, 0.064]),
    sheet!("brick", [0.099, 0.068, 0.056]),
    sheet!("plaster", [0.236, 0.234, 0.237]),
    sheet!("slate", [0.067, 0.077, 0.095]),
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

impl Stuff {
    /// Index into [`SHEETS`], and the metres that one repeat covers.
    fn sheet(self) -> Option<(usize, f32)> {
        Some(match self {
            Self::Cobble => (0, COBBLE_TILE_M),
            Self::Brick => (1, 1.),
            Self::Plaster => (2, 2.),
            Self::Stone => (2, 2.6),
            // Eight courses per tile match the 0.3 m modelled slates.
            Self::Slate => (3, 2.4),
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
    let source = concat!(
        include_str!("masonry.wesl"),
        "\n",
        include_str!("gleam.wgsl"),
        "\n",
        include_str!("mist.wgsl"),
        "\n",
        include_str!("world.wgsl")
    );
    app.world_mut()
        .resource_mut::<Assets<Shader>>()
        .insert(
            MASONRY.id(),
            Shader::from_wesl(source, "elnath_masonry.wesl"),
        )
        .unwrap();
    let mut images = app.world_mut().resource_mut::<Assets<Image>>();
    for (i, sheet) in SHEETS.iter().enumerate() {
        for (map, (channel, bytes)) in maps(i).iter().zip(sheet.bytes.iter().enumerate()) {
            // Only albedo is encoded as sRGB.
            images
                .insert(map.id(), paint::sheet(bytes, channel == 0))
                .unwrap();
        }
    }
    app.add_plugins(MaterialPlugin::<Masonry>::default());
}

/// Also catches stone streamed in after the weather last changed.
pub(crate) fn soak(shade: Res<Shade>, materials: Option<ResMut<Assets<Masonry>>>) {
    if let Some(mut materials) = materials {
        refresh(&mut materials, |weathered| weathered.wet = shade.wet);
    }
}

/// Applies `change` to the materials it would alter and no others, so
/// unchanged ones aren't uploaded again.
pub(crate) fn refresh(materials: &mut ResMut<Assets<Masonry>>, change: impl Fn(&mut Weathered)) {
    let stale: Vec<_> = materials
        .iter()
        .filter(|(_, material)| {
            let mut next = material.extension.clone();
            change(&mut next);
            next != material.extension
        })
        .map(|(id, _)| id)
        .collect();
    for id in stale {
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
    use super::*;
    use crate::facade::{Finish, Kit, cuboid};
    use bevy::mesh::{MeshVertexAttribute, VertexAttributeValues::*};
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
            for (i, bytes) in sheet.bytes.into_iter().enumerate() {
                let image = paint::sheet(bytes, i == 0);
                assert_eq!(image.texture_descriptor.format.is_srgb(), i == 0);
                assert_eq!(image.texture_descriptor.mip_level_count, 10);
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
}
