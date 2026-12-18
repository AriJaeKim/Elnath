//! Only the bundled rig guarantees rigid joints, longitudinal UVs and the RG sweep map.
use bevy::{
    asset::uuid_handle,
    camera::visibility::DynamicSkinnedMeshBounds,
    gltf::GltfMaterialName,
    light::NotShadowCaster,
    mesh::{MeshVertexBufferLayoutRef, morph::MeshMorphWeights, skinning::SkinnedMesh},
    pbr::{MaterialPipeline, MaterialPipelineKey},
    prelude::*,
    render::render_resource::{
        AsBindGroup, Face, RenderPipelineDescriptor, SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
};
use bevy_vrm1::prelude::{
    EffectiveExpressionWeights, MToonMaterial, OutlineWidthMode, VrmSystemSets,
};

const SHADER: Handle<Shader> = uuid_handle!("c163f53e-e73f-4e2a-b689-dc4d15419253");

pub fn register(app: &mut App) {
    app.world_mut()
        .resource_mut::<Assets<Shader>>()
        .insert(
            SHADER.id(),
            Shader::from_wesl(
                concat!(include_str!("silk.wesl"), include_str!("lantern.wgsl")),
                "elnath_silk.wesl",
            ),
        )
        .unwrap();
    app.add_plugins(MaterialPlugin::<Silk>::default())
        // SpawnScene runs after Update. Replace the imported material before
        // first extraction, as the VRM outline pass caches entity IDs.
        .add_systems(PostUpdate, dress.before(TransformSystems::Propagate))
        .add_systems(
            PostUpdate,
            paint_expression
                .after(VrmSystemSets::Expressions)
                .after(dress),
        );
}

#[derive(Component)]
pub struct Aster;

/// Player override only. Overlays keep their own MToon material pass.
#[derive(Component)]
pub struct CustomAvatar;

#[derive(Asset, TypePath, AsBindGroup, Debug, Clone, Default)]
#[bind_group_data(bool)]
pub struct Silk {
    #[uniform(0)]
    pub color: LinearRgba,
    #[uniform(0)]
    pub shade: LinearRgba,
    #[uniform(0)]
    pub highlight: LinearRgba,
    #[uniform(0)]
    pub rim_fill: Vec3,
    #[uniform(0)]
    pub rim_key: Vec3,
    #[uniform(0)]
    pub torso: Vec4,
    #[uniform(0)]
    pub limbs: Vec2,
    #[uniform(0)]
    pub kind: u32,
    #[uniform(0)]
    pub custom: u32,
    #[uniform(0)]
    pub has_sweep: u32,
    #[uniform(0)]
    pub outline_width_m: f32,
    #[uniform(0)]
    pub vowels: Vec4,
    #[uniform(0)]
    pub expression: Vec4,
    #[texture(1)]
    #[sampler(2)]
    pub paint: Option<Handle<Image>>,
    #[texture(3)]
    #[sampler(4)]
    pub sweep: Option<Handle<Image>>,
}

// Keep in sync with silk.wesl.
pub const FACE: u32 = 1;
pub const HAIR: u32 = 2;
pub const IRIS: u32 = 3;
pub const HULL: u32 = 4;
const JEWEL: u32 = 5;
const LASH: u32 = 6;
const SCLERA: u32 = 7;
const LEATHER: u32 = 8;
const SKIN: u32 = 9;
const CLOTH: u32 = 10;

impl From<&Silk> for bool {
    fn from(silk: &Silk) -> bool {
        silk.kind == HULL
    }
}

impl Material for Silk {
    fn vertex_shader() -> ShaderRef {
        SHADER.into()
    }
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }
    fn specialize(
        _: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _: &MeshVertexBufferLayoutRef,
        key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        if key.bind_group_data {
            descriptor.primitive.cull_mode = Some(Face::Front);
        }
        Ok(())
    }
}

#[derive(bevy::ecs::query::QueryData)]
pub(crate) struct Part {
    entity: Entity,
    name: Option<&'static GltfMaterialName>,
    head_copy: Has<bevy_vrm1::prelude::VrmHeadOnly>,
    morph: Option<&'static MeshMorphWeights>,
    mesh: &'static Mesh3d,
    skin: &'static SkinnedMesh,
    material: &'static MeshMaterial3d<MToonMaterial>,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Fabrics<'w> {
    sources: Res<'w, Assets<MToonMaterial>>,
    materials: ResMut<'w, Assets<Silk>>,
}

fn surface(name: &str) -> (u32, bool) {
    let kind = match name {
        "face" | "porcelain" => FACE,
        "skin" | "bodyskin" | "concha" => SKIN,
        "hair" | "lilac" => HAIR,
        "iris" | "tide" | "steel" => IRIS,
        "gold" | "jade" | "sole" => JEWEL,
        "lash" | "brow" => LASH,
        "ivory" | "sclera" => SCLERA,
        "ink" | "boot" | "leather" => LEATHER,
        _ => 0,
    };
    let outline = !matches!(kind, IRIS | LASH | SCLERA) && !matches!(name, "gold" | "jade" | "ink");
    (kind, outline)
}

fn custom_surface(name: &str) -> (u32, bool) {
    // Blender appends numeric suffixes to duplicated material names.
    let mut tokens = name.rsplit('.');
    let paint = tokens
        .find(|s| !s.is_empty() && !s.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or("");
    let paint = paint.to_ascii_lowercase();
    match paint.as_str() {
        "ice" | "lip" | "rose" | "catchlight" => (0, false),
        "carbon" | "cloth" | "fabric" | "garment" | "jacket" | "shirt" | "shorts" | "pants"
        | "skirt" | "dress" | "scarf" | "primary" | "secondary" => (CLOTH, true),
        _ => surface(&paint),
    }
}

fn custom_outline(source: &MToonMaterial) -> bool {
    source.outline.mode == OutlineWidthMode::WorldCoordinates
        && source.outline.width_factor.is_finite()
        && source.outline.width_factor > 0.0
}

pub(crate) fn custom_colors(
    source: &MToonMaterial,
    kind: u32,
) -> (LinearRgba, LinearRgba, LinearRgba) {
    let shade = source.shade.color;
    let shade = if shade == LinearRgba::WHITE || shade == LinearRgba::BLACK {
        LinearRgba::rgb(0.54, 0.48, 0.75)
    } else {
        shade
    };
    let highlight = match kind {
        HAIR => LinearRgba::rgb(0.17, 0.13, 0.21),
        IRIS => LinearRgba::WHITE,
        _ => LinearRgba::BLACK,
    };
    (source.base_color.to_linear(), shade, highlight)
}

type Outfits<'w, 's> = Query<'w, 's, Has<CustomAvatar>, Or<(With<Aster>, With<CustomAvatar>)>>;

pub(crate) fn dress(
    mut commands: Commands,
    parents: Query<&ChildOf>,
    roots: Outfits,
    parts: Query<Part, Added<MeshMaterial3d<MToonMaterial>>>,
    fabrics: Fabrics,
    rim: Res<crate::scenery::RimLight>,
) {
    let Fabrics {
        sources,
        mut materials,
    } = fabrics;
    // Update existing outfits only at phase changes. Streamed rigs inherit
    // the current pair on creation, even when the clock hasn't changed.
    if rim.is_changed() {
        for (_, material) in materials.iter_mut() {
            material.rim_fill = rim.fill;
            material.rim_key = rim.key;
        }
    }
    for part in &parts {
        let Some((root, custom)) = parents
            .iter_ancestors(part.entity)
            .find_map(|e| roots.get(e).ok().map(|custom| (e, custom)))
        else {
            continue;
        };
        let Some(source) = sources.get(&part.material.0) else {
            continue;
        };
        // Silk is opaque. Preserve alpha cutouts and blended layers in MToon.
        if custom && source.alpha_mode != AlphaMode::Opaque {
            continue;
        }
        // bevy_vrm1 splits mixed head/body primitives for first-person views.
        // The head sibling shares its MToon handle but loses GltfMaterialName.
        let mut name = part.name;
        if custom && part.head_copy && name.is_none() {
            let parent = parents.get(part.entity).unwrap().parent();
            name = parts.iter().find_map(|sibling| {
                (sibling.material.0 == part.material.0
                    && parents
                        .get(sibling.entity)
                        .is_ok_and(|p| p.parent() == parent))
                .then_some(sibling.name)
                .flatten()
            });
            if let Some(name) = name {
                commands.entity(part.entity).insert(name.clone());
            }
        }
        let name = name.map_or("", |n| n.0.as_str());
        let (kind, outline) = if custom {
            custom_surface(name)
        } else {
            surface(name.rsplit('.').next().unwrap())
        };
        let (color, shade, highlight) = if custom {
            commands
                .entity(part.entity)
                .insert(crate::fitting::OriginalPaint(part.material.0.clone()));
            custom_colors(source, kind)
        } else {
            (source.base_color.to_linear(), default(), default())
        };
        let silk = materials.add(Silk {
            color,
            shade,
            highlight,
            custom: custom.into(),
            kind,
            rim_fill: rim.fill,
            rim_key: rim.key,
            vowels: Vec4::ZERO,
            expression: Vec4::ZERO,
            paint: source.base_color_texture.clone(),
            has_sweep: source.shading_shift_texture.is_some().into(),
            sweep: source.shading_shift_texture.clone(),
            ..default()
        });
        // Removing MToon also opts this part out of its world-space outline pass.
        commands
            .entity(part.entity)
            .remove::<MeshMaterial3d<MToonMaterial>>()
            .insert(MeshMaterial3d(silk));
        if !custom && matches!(kind, FACE | IRIS | LASH | SCLERA) {
            commands.entity(part.entity).insert(Portrait(root));
        }
        if outline && (!custom || custom_outline(source)) {
            let tint = source.base_color.to_linear();
            let ink = materials.add(Silk {
                kind: HULL,
                custom: custom.into(),
                outline_width_m: source.outline.width_factor,
                color: if kind == FACE {
                    LinearRgba::rgb(0.14, 0.031, 0.05)
                } else {
                    LinearRgba::rgb(
                        0.019 + 0.095 * tint.red,
                        0.008 + 0.045 * tint.green,
                        0.036 + 0.095 * tint.blue,
                    )
                },
                ..default()
            });
            let mut hull = commands.spawn((
                ChildOf(part.entity),
                part.mesh.clone(),
                part.skin.clone(),
                MeshMaterial3d(ink),
                DynamicSkinnedMeshBounds,
                NotShadowCaster,
            ));
            if let Some(weights) = part.morph {
                hull.insert(weights.clone());
            }
        }
    }
}

#[derive(Component)]
struct Portrait(Entity);

fn paint_expression(
    parts: Query<(&Portrait, &MeshMaterial3d<Silk>)>,
    roots: Query<&EffectiveExpressionWeights>,
    mut materials: ResMut<Assets<Silk>>,
) {
    for (portrait, handle) in &parts {
        let Ok(weights) = roots.get(portrait.0) else {
            continue;
        };
        let get = |name: &str| weights.0.get(name).copied().unwrap_or_default();
        let Some(part) = materials.get(&handle.0) else {
            continue;
        };
        let (vowels, expression) = if part.kind == FACE {
            (
                Vec4::new(get("aa"), get("ih"), get("ou"), get("ee")),
                Vec4::new(get("oh"), 0., get("happy"), get("relaxed")),
            )
        } else {
            (
                Vec4::ZERO,
                Vec4::new(0., get("blink"), get("happy"), get("relaxed")),
            )
        };
        if part.vowels != vowels || part.expression != expression {
            let mut part = materials.get_mut(&handle.0).unwrap();
            part.vowels = vowels;
            part.expression = expression;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_faces_forward_optional_sweep_and_material_width_to_silk() {
        let mut app = App::new();
        app.init_resource::<Assets<MToonMaterial>>()
            .init_resource::<Assets<Silk>>()
            .init_resource::<crate::scenery::RimLight>()
            .add_systems(Update, dress);
        let cases = [(Some(Handle::<Image>::default()), 0.00035), (None, 0.0008)];
        let parts = cases.clone().map(|(texture, width)| {
            let world = app.world_mut();
            let root = world.spawn(CustomAvatar).id();
            let mut source = MToonMaterial {
                shading_shift_texture: texture,
                ..default()
            };
            source.outline.mode = OutlineWidthMode::WorldCoordinates;
            source.outline.width_factor = width;
            let handle = world.resource_mut::<Assets<MToonMaterial>>().add(source);
            world
                .spawn((
                    ChildOf(root),
                    GltfMaterialName("face".into()),
                    Mesh3d::default(),
                    SkinnedMesh::default(),
                    MeshMaterial3d(handle),
                ))
                .id()
        });
        app.update();
        let world = app.world();
        let silk = |e| {
            let handle = world.get::<MeshMaterial3d<Silk>>(e).unwrap();
            world.resource::<Assets<Silk>>().get(&handle.0).unwrap()
        };
        for (part, (texture, width)) in parts.into_iter().zip(cases) {
            assert_eq!(silk(part).kind, FACE);
            assert_eq!(silk(part).has_sweep, u32::from(texture.is_some()));
            assert_eq!(silk(part).sweep, texture);
            let hull = world.get::<Children>(part).unwrap()[0];
            assert_eq!(silk(hull).kind, HULL);
            assert_eq!(silk(hull).outline_width_m, width);
        }
    }

    #[test]
    fn custom_materials_match_aliases_and_blender_suffixes() {
        for (names, kind, outline) in [
            ("Face PORCELAIN", FACE, true),
            ("skin.001 BodySkin concha", SKIN, true),
            ("Hair lilac", HAIR, true),
            ("Iris Tide Steel", IRIS, false),
            ("Lash.001 Brow", LASH, false),
            ("ivory SCLERA", SCLERA, false),
            ("ink", LEATHER, false),
            ("Boot Leather", LEATHER, true),
            ("Gold Jade.001", JEWEL, false),
            ("Sole", JEWEL, true),
            ("Carbon jacket.primary.002 cloth Shirt shorts", CLOTH, true),
            ("lip.001 Rose ice.002 catchlight", 0, false),
            ("unknown", 0, true),
        ] {
            for name in names.split_whitespace() {
                assert_eq!(custom_surface(name), (kind, outline), "{name}");
            }
        }
        assert_eq!(custom_surface(""), (0, true));
    }

    #[test]
    fn custom_hulls_require_enabled_positive_width() {
        let mut source = MToonMaterial::default();
        source.outline.width_factor = 0.00055;
        assert!(!custom_outline(&source));
        source.outline.mode = OutlineWidthMode::WorldCoordinates;
        assert!(custom_outline(&source));
        for width in [0., -0.01, f32::NAN, f32::INFINITY] {
            source.outline.width_factor = width;
            assert!(!custom_outline(&source));
        }
        assert_eq!(surface("rose"), (0, true));
        assert_eq!(surface("carbon"), (0, true));
    }

    #[test]
    fn cheek_maps_favor_opposite_lights_and_split_under_the_fringe() {
        let map = image::load_from_memory(include_bytes!("../../../assets/textures/shift.png"))
            .unwrap()
            .to_rgb8();
        let [r, g, _] = map[(190, 296)].0;
        assert!(r > g);
        let [r, g, _] = map[(322, 296)].0;
        assert!(g > r);
        assert_ne!(map[(199, 231)][0], map[(313, 231)][1]);
        // At the nose the two sweeps must share a lit bridge and let
        // the tip fall into shadow under either grazing light.
        for channel in 0..2 {
            assert!(map[(256, 302)][channel] > 188); // 0.5 in linear light
            assert!(map[(256, 367)][channel] < 188);
        }
    }
}
