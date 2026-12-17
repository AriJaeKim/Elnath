//! World surfaces share Bevy's forward vertex stage and sun shadow atlas.
use bevy::{
    asset::uuid_handle,
    image::{ImageAddressMode, ImageSampler, ImageSamplerDescriptor},
    mesh::MeshVertexBufferLayoutRef,
    pbr::{MaterialPipeline, MaterialPipelineKey},
    prelude::*,
    render::render_resource::{
        AsBindGroup, RenderPipelineDescriptor, SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
};

const WORLD: Handle<Shader> = uuid_handle!("e42ce018-d111-4fb7-8358-6b35bb31997f");

const MASK: Handle<Shader> = uuid_handle!("613bb3ac-4003-43a5-88ea-70ac0c279e66");

// The seven source sheets are square, power-of-two PNGs. Generate the mip
// chain once per sheet so oblique roads and distant roofs stay stable.
fn sheet(bytes: &[u8], srgb: bool) -> Image {
    let mut level = image::load_from_memory(bytes).unwrap().into_rgba8();
    let mut image = Image::from_dynamic(level.clone().into(), srgb, default());
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        anisotropy_clamp: 4,
        ..ImageSamplerDescriptor::linear()
    });
    while level.width() > 1 {
        let side = level.width() / 2;
        level = image::imageops::resize(&level, side, side, image::imageops::FilterType::Triangle);
        image
            .data
            .as_mut()
            .unwrap()
            .extend_from_slice(level.as_raw());
        image.texture_descriptor.mip_level_count += 1;
    }
    image
}

pub fn register(app: &mut App) {
    // Bevy 0.20 links its view, light and shadow modules through WESL.
    let source = concat!(
        include_str!("forward.wesl"),
        include_str!("lantern.wgsl"),
        "\n",
        include_str!("world.wgsl")
    );
    app.world_mut()
        .resource_mut::<Assets<Shader>>()
        .insert(WORLD.id(), Shader::from_wesl(source, "elnath_world.wesl"))
        .unwrap();
    app.world_mut()
        .resource_mut::<Assets<Shader>>()
        .insert(
            MASK.id(),
            Shader::from_wesl(include_str!("mask.wesl"), "elnath_mask.wesl"),
        )
        .unwrap();
    let mut images = app.world_mut().resource_mut::<Assets<Image>>();
    for (paint, bytes) in [
        (
            Paint::TIMBER,
            include_bytes!("../../../assets/textures/timber.png").as_slice(),
        ),
        (
            Paint::WATER,
            include_bytes!("../../../assets/textures/water.png").as_slice(),
        ),
        (
            Paint::LEAVES,
            include_bytes!("../../../assets/textures/leaves.png").as_slice(),
        ),
        (
            Paint::MEADOW,
            include_bytes!("../../../assets/textures/meadow.png").as_slice(),
        ),
        (
            Paint::PAVERS,
            include_bytes!("../../../assets/textures/stone.png").as_slice(),
        ),
        (
            Paint::ROOF,
            include_bytes!("../../../assets/textures/roof.png").as_slice(),
        ),
        (
            Paint::PLASTER,
            include_bytes!("../../../assets/textures/plaster.png").as_slice(),
        ),
    ] {
        images
            .insert(
                paint.texture.id(),
                sheet(bytes, paint.surface != Paint::WATER.surface),
            )
            .unwrap();
    }
    app.add_plugins(MaterialPlugin::<Paint>::default());
}

#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub struct Paint {
    #[uniform(0)]
    color: LinearRgba,
    #[uniform(0)]
    surface: u32,
    #[texture(1)]
    #[sampler(2)]
    texture: Handle<Image>,
}

impl Paint {
    pub fn solid(rgb: u32) -> Self {
        let [_, r, g, b] = rgb.to_be_bytes();
        Self {
            color: Color::srgb_u8(r, g, b).to_linear(),
            ..Self::TIMBER
        }
    }

    // Matches the surface constants in world.wgsl.
    pub const TIMBER: Self = Self::surface(0);
    pub const SKY: Self = Self::surface(1);
    pub const WATER: Self = Self::surface(2);
    pub const LEAVES: Self = Self::surface(3);
    pub const MEADOW: Self = Self::surface(4);
    pub const PAVERS: Self = Self::surface(5);
    pub const ROOF: Self = Self::surface(6);

    pub const PLASTER: Self = Self::surface(7);

    const fn surface(surface: u32) -> Self {
        Self {
            color: LinearRgba::WHITE,
            surface,
            // The sky does not sample its binding. Share timber's placeholder.
            texture: Handle::Uuid(
                bevy::asset::uuid::Uuid::from_u128(
                    0x48f1_8f20_caf2_42ea_bb38_731f_4200_0000
                        + if surface == 1 { 0 } else { surface as u128 },
                ),
                std::marker::PhantomData,
            ),
        }
    }

    pub fn tinted(self, rgb: u32) -> Self {
        Self {
            surface: self.surface,
            texture: self.texture,
            ..Self::solid(rgb)
        }
    }
}

impl Material for Paint {
    fn fragment_shader() -> ShaderRef {
        WORLD.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        if self.surface == Self::LEAVES.surface {
            AlphaMode::Mask(0.42)
        } else {
            AlphaMode::Opaque
        }
    }

    fn prepass_fragment_shader() -> ShaderRef {
        MASK.into()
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
