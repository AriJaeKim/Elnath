//! Only the bundled rig guarantees rigid joints, longitudinal UVs and the RG sweep map.
use bevy::{
    asset::uuid_handle,
    camera::visibility::DynamicSkinnedMeshBounds,
    gltf::GltfMaterialName,
    light::NotShadowCaster,
    mesh::{MeshVertexBufferLayoutRef, skinning::SkinnedMesh},
    pbr::{MaterialPipeline, MaterialPipelineKey},
    prelude::*,
    render::render_resource::{
        AsBindGroup, Face, RenderPipelineDescriptor, SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
};
use bevy_vrm1::prelude::{EffectiveExpressionWeights, MToonMaterial, VrmSystemSets};

const SHADER: Handle<Shader> = uuid_handle!("c163f53e-e73f-4e2a-b689-dc4d15419253");

pub fn register(app: &mut App) {
    app.world_mut()
        .resource_mut::<Assets<Shader>>()
        .insert(
            SHADER.id(),
            Shader::from_wesl(include_str!("silk.wesl"), "elnath_silk.wesl"),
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

#[derive(Asset, TypePath, AsBindGroup, Debug, Clone, Default)]
#[bind_group_data(bool)]
pub struct Silk {
    #[uniform(0)]
    color: LinearRgba,
    #[uniform(0)]
    pub kind: u32,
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

fn palette(name: &str, slot: usize) -> Option<Color> {
    let colors = match name {
        "teal" => [0xb33f58u32, 0x405cba, 0x9d4ca0, 0x487548],
        "hair" => [0x542846, 0x903639, 0x303558, 0x8b542d],
        "lilac" => [0x904967, 0xd16848, 0x646996, 0xdd9452],
        _ => return None,
    };
    let [_, r, g, b] = colors[slot % colors.len()].to_be_bytes();
    Some(Color::srgb_u8(r, g, b))
}

#[derive(bevy::ecs::query::QueryData)]
struct Part {
    entity: Entity,
    name: &'static GltfMaterialName,
    mesh: &'static Mesh3d,
    skin: &'static SkinnedMesh,
    material: &'static MeshMaterial3d<MToonMaterial>,
}

#[derive(bevy::ecs::system::SystemParam)]
struct Fabrics<'w> {
    sources: Res<'w, Assets<MToonMaterial>>,
    materials: ResMut<'w, Assets<Silk>>,
}

fn dress(
    mut commands: Commands,
    parents: Query<&ChildOf>,
    roots: Query<&ChildOf, With<Aster>>,
    residents: Query<&crate::Resident>,
    valley: Res<crate::Valley>,
    parts: Query<Part, Added<GltfMaterialName>>,
    fabrics: Fabrics,
) {
    let Fabrics {
        sources,
        mut materials,
    } = fabrics;
    for part in &parts {
        let Some((root, actor)) = parents
            .iter_ancestors(part.entity)
            .find_map(|e| roots.get(e).ok().map(|actor| (e, actor)))
        else {
            continue;
        };
        let Some(source) = sources.get(&part.material.0) else {
            continue;
        };
        let name = part.name.0.as_str();
        let color = residents
            .get(actor.parent())
            .ok()
            .and_then(|r| palette(name, usize::from(valley.houses[r.slot].resident.home.slot)))
            .unwrap_or(source.base_color);
        let kind = match name {
            "face" => FACE,
            "hair" | "lilac" => HAIR,
            "iris" => IRIS,
            "gold" | "jade" | "sole" => JEWEL,
            "lash" => LASH,
            "ivory" => SCLERA,
            "ink" | "boot" => LEATHER,
            _ => 0,
        };
        let silk = materials.add(Silk {
            color: color.to_linear(),
            kind,
            vowels: Vec4::ZERO,
            expression: Vec4::ZERO,
            paint: source.base_color_texture.clone(),
            sweep: source.shading_shift_texture.clone(),
        });
        // Removing MToon also opts this part out of its world-space outline pass.
        commands
            .entity(part.entity)
            .remove::<MeshMaterial3d<MToonMaterial>>()
            .insert(MeshMaterial3d(silk));
        if matches!(kind, FACE | IRIS | LASH | SCLERA) {
            commands.entity(part.entity).insert(Portrait(root));
        }
        if !matches!(name, "iris" | "ivory" | "gold" | "jade" | "ink" | "lash") {
            let tint = color.to_linear();
            let ink = materials.add(Silk {
                kind: HULL,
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
            commands.spawn((
                ChildOf(part.entity),
                part.mesh.clone(),
                part.skin.clone(),
                MeshMaterial3d(ink),
                DynamicSkinnedMeshBounds,
                NotShadowCaster,
            ));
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
    }
}
