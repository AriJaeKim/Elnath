//! World surfaces share Bevy's forward vertex stage and sun shadow atlas.
use crate::{atmosphere::Air, scenery::Shade};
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

// The source sheets are square, power-of-two PNGs. Generate the mip chain
// once per sheet so oblique roads and distant roofs stay stable.
pub(crate) fn sheet(bytes: &[u8], srgb: bool) -> Image {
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
        include_str!("gleam.wgsl"),
        "\n",
        include_str!("mist.wgsl"),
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
    // Rain rings on water, from 0 (dry) to 1 (storm).
    #[uniform(0)]
    wet: f32,
    // Kept current by horizon::match_sky.
    #[uniform(0)]
    pub(crate) air: Air,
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
    pub const PLASTER: Self = Self::surface(7);

    const fn surface(surface: u32) -> Self {
        Self {
            color: LinearRgba::WHITE,
            surface,
            wet: 0.,
            air: Air::NEUTRAL,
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

// Also catches water streamed in after the weather last changed. Only touch
// stale materials so unchanged ones aren't uploaded again. Reuses its scratch
// buffer so steady-state and wet-transition frames allocate 0 bytes.
pub(crate) fn soak(
    shade: Res<Shade>,
    mut materials: ResMut<Assets<Paint>>,
    mut last_wet: Local<Option<u32>>,
    mut stale: Local<Vec<AssetId<Paint>>>,
) {
    let wet = shade.wet;
    let wet_bits = wet.to_bits();
    if *last_wet == Some(wet_bits) && !materials.is_changed() {
        return;
    }
    stale.clear();
    stale.extend(
        materials
            .iter()
            .filter(|(_, paint)| paint.surface == Paint::WATER.surface && paint.wet != wet)
            .map(|(id, _)| id),
    );
    for id in stale.drain(..) {
        if let Some(mut paint) = materials.get_mut(id) {
            paint.wet = wet;
        }
    }
    *last_wet = Some(wet_bits);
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

#[cfg(test)]
mod tests {
    use super::*;
    use elnath_sim::{Weather, WorldClock};

    fn sky(weather: Weather) -> Shade {
        let clock = WorldClock::at(42, 0);
        WorldClock { weather, ..clock }.into()
    }

    #[test]
    fn rain_rings_streamed_water_and_clear_skies_calm_it() {
        let mut app = App::new();
        app.init_resource::<Assets<Paint>>()
            .add_systems(Update, soak);
        let mut materials = app.world_mut().resource_mut::<Assets<Paint>>();
        let water = materials.add(Paint::WATER);
        let timber = materials.add(Paint::TIMBER);
        for weather in [
            Weather::Clear,
            Weather::Rain,
            Weather::Storm,
            Weather::Breeze,
        ] {
            app.insert_resource(sky(weather));
            app.update();
            let materials = app.world().resource::<Assets<Paint>>();
            let wet = materials.get(&water).unwrap().wet;
            if matches!(weather, Weather::Rain | Weather::Storm) {
                assert!(wet > 0.);
            } else {
                assert_eq!(wet, 0.);
            }
            assert_eq!(materials.get(&timber).unwrap().wet, 0.);
        }
    }

    #[test]
    fn steady_state_and_wet_transition_soak_allocate_zero_heap() {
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
            .init_asset::<Paint>()
            .init_resource::<Meter>()
            .edit_schedule(Update, |s| {
                s.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
            })
            .add_systems(Update, (meter_start, soak, meter_stop).chain());

        let (water_a, water_b, timber) = {
            let mut materials = app.world_mut().resource_mut::<Assets<Paint>>();
            (
                materials.add(Paint::WATER),
                materials.add(Paint::WATER),
                materials.add(Paint::TIMBER),
            )
        };
        app.insert_resource(sky(Weather::Rain));

        // Warm up the reused scratch buffer and Bevy's asset event queue across
        // one change and one steady frame.
        app.update();
        app.update();

        // Steady-state ticks must perform 0 heap allocations.
        app.world_mut().resource_mut::<Meter>().allocs = 0;
        for _ in 0..60 {
            app.update();
        }
        assert_eq!(
            app.world().resource::<Meter>().allocs,
            0,
            "steady-state paint::soak must perform 0 heap allocations"
        );

        // Continuous wet-transition ticks must also reuse the scratch buffer with 0 allocs.
        app.world_mut().resource_mut::<Meter>().allocs = 0;
        for i in 1..=60 {
            app.world_mut().resource_mut::<Shade>().wet = i as f32 / 60.;
            app.update();
        }
        assert_eq!(
            app.world().resource::<Meter>().allocs,
            0,
            "wet-transition paint::soak must perform 0 heap allocations"
        );
        {
            let materials = app.world().resource::<Assets<Paint>>();
            assert!((materials.get(&water_a).unwrap().wet - 1.).abs() < 1e-6);
            assert!((materials.get(&water_b).unwrap().wet - 1.).abs() < 1e-6);
            assert_eq!(materials.get(&timber).unwrap().wet, 0.);
        }

        // Newly streamed water material is still caught when weather has not changed.
        let streamed = app
            .world_mut()
            .resource_mut::<Assets<Paint>>()
            .add(Paint::WATER);
        app.update();
        assert!(
            (app.world()
                .resource::<Assets<Paint>>()
                .get(&streamed)
                .unwrap()
                .wet
                - 1.)
                .abs()
                < 1e-6
        );
    }
}
