//! World surfaces share Bevy's forward vertex stage and sun shadow atlas.
use bevy::{
    asset::uuid_handle,
    mesh::MeshVertexBufferLayoutRef,
    pbr::{MaterialPipeline, MaterialPipelineKey},
    prelude::*,
    render::render_resource::{
        AsBindGroup, RenderPipelineDescriptor, SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
};

const WORLD: Handle<Shader> = uuid_handle!("e42ce018-d111-4fb7-8358-6b35bb31997f");

pub fn register(app: &mut App) {
    // Bevy 0.20 links its view, light and shadow modules through WESL.
    let source = concat!(
        include_str!("forward.wesl"),
        "\n",
        include_str!("world.wgsl")
    );
    app.world_mut()
        .resource_mut::<Assets<Shader>>()
        .insert(WORLD.id(), Shader::from_wesl(source, "elnath_world.wesl"))
        .unwrap();
    app.add_plugins(MaterialPlugin::<Paint>::default());
}

#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub struct Paint {
    #[uniform(0)]
    color: LinearRgba,
    #[uniform(0)]
    surface: u32,
}

impl Paint {
    pub fn solid(rgb: u32) -> Self {
        let [_, r, g, b] = rgb.to_be_bytes();
        Self {
            color: Color::srgb_u8(r, g, b).to_linear(),
            surface: 0,
        }
    }

    // Matches the surface constants in world.wgsl.
    pub const SKY: Self = Self::surface(1);
    pub const WATER: Self = Self::surface(2);
    pub const LEAVES: Self = Self::surface(3);
    pub const MEADOW: Self = Self::surface(4);
    pub const PAVERS: Self = Self::surface(5);
    pub const ROOF: Self = Self::surface(6);

    const fn surface(surface: u32) -> Self {
        Self {
            color: LinearRgba::WHITE,
            surface,
        }
    }

    pub fn tinted(self, rgb: u32) -> Self {
        Self {
            surface: self.surface,
            ..Self::solid(rgb)
        }
    }
}

impl Material for Paint {
    fn fragment_shader() -> ShaderRef {
        WORLD.into()
    }

    fn specialize(
        _: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _: &MeshVertexBufferLayoutRef,
        _: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        // The dome is seen from inside, and grass blades have two visible sides.
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
}
