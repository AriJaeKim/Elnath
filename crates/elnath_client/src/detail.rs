//! How much screen-space shading the camera pays for. Presentation only.
use crate::Chase;
use bevy::{
    asset::{RenderAssetUsages, uuid_handle},
    core_pipeline::prepass::{DepthPrepass, NormalPrepass},
    image::ImageSampler,
    input::InputSystems,
    light::{FogVolume, VolumetricFog},
    pbr::{ContactShadows, ScreenSpaceAmbientOcclusion, ScreenSpaceAmbientOcclusionQualityLevel},
    prelude::*,
    render::{
        occlusion_culling::OcclusionCulling,
        render_resource::{Extent3d, TextureDimension, TextureFormat},
    },
};

/// Set with `--detail` and F9.
#[derive(Resource, Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) enum Detail {
    #[default]
    Full,
    Low,
}

impl Detail {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "full" => Some(Self::Full),
            "low" => Some(Self::Low),
            _ => None,
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Full => Self::Low,
            Self::Low => Self::Full,
        }
    }
}

/// The switches behind a [`Detail`]. Render QA times them one at a time.
#[derive(Resource, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Effects {
    pub occlusion: bool,
    pub contact: bool,
    /// Glow in the air around lit lamps.
    pub glow: bool,
}

impl Effects {
    pub const NONE: Self = Self {
        occlusion: false,
        contact: false,
        glow: false,
    };
    pub const FULL: Self = Self {
        occlusion: true,
        contact: true,
        glow: true,
    };
}

impl From<Detail> for Effects {
    fn from(detail: Detail) -> Self {
        match detail {
            Detail::Full => Self::FULL,
            Detail::Low => Self::NONE,
        }
    }
}

/// A lamp lights the air this far from its flame.
pub(crate) const GLOW_M: f32 = 1.1;
/// Steps of a view ray through one glow, 9 cm apart at most.
const GLOW_STEPS: u32 = 24;
const MIST: Handle<Image> = uuid_handle!("6f0cf0f7-7c43-4c0e-8f56-0b0b9bd0f7c1");
const MIST_CELLS: u32 = 24;

/// Air around a lamp. It holds light only while the lamp is a `VolumetricLight`,
/// and has no color of its own, so it never adds to the distance fog.
pub(crate) fn mist() -> impl Bundle {
    (
        FogVolume {
            density_texture: Some(MIST),
            density_factor: MIST_CLEAR,
            absorption: 0.,
            scattering: 0.3,
            scattering_asymmetry: 0.35,
            light_intensity: 9.,
            ..default()
        },
        Transform::from_scale(Vec3::splat(2. * GLOW_M)),
    )
}

pub(crate) const MIST_CLEAR: f32 = 0.16;
pub(crate) const MIST_RAIN: f32 = 0.42;

/// Density over a unit cube, 1 at the centre and 0 on every face.
fn puff() -> Image {
    let half = MIST_CELLS as f32 / 2.;
    let at = |i: u32| (i as f32 + 0.5 - half) / (half - 0.5);
    let mut cells = Vec::with_capacity(MIST_CELLS.pow(3) as usize);
    for z in 0..MIST_CELLS {
        for y in 0..MIST_CELLS {
            for x in 0..MIST_CELLS {
                let r2 = Vec3::new(at(x), at(y), at(z)).length_squared();
                cells.push(((1. - r2).max(0.).powi(2) * 255.).round() as u8);
            }
        }
    }
    let mut image = Image::new(
        Extent3d {
            width: MIST_CELLS,
            height: MIST_CELLS,
            depth_or_array_layers: MIST_CELLS,
        },
        TextureDimension::D3,
        cells,
        TextureFormat::R8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::linear();
    image
}

pub fn register(app: &mut App) {
    app.world_mut()
        .resource_mut::<Assets<Image>>()
        .insert(MIST.id(), puff())
        .unwrap();
}

/// Keeps a level chosen on the command line.
pub fn controls(app: &mut App) {
    app.init_resource::<Detail>()
        .insert_resource(Effects::FULL)
        .add_systems(PreUpdate, (cycle, choose).chain().after(InputSystems))
        .add_systems(PostUpdate, outfit);
}

fn cycle(keys: Res<ButtonInput<KeyCode>>, mut detail: ResMut<Detail>) {
    if keys.just_pressed(KeyCode::F9) {
        *detail = detail.next();
        info!("Detail: {:?}", *detail);
    }
}

fn choose(detail: Res<Detail>, mut effects: ResMut<Effects>) {
    if detail.is_changed() {
        effects.set_if_neq((*detail).into());
    }
}

fn outfit(
    mut commands: Commands,
    effects: Res<Effects>,
    cameras: Query<(Entity, Ref<Chase>), With<Camera3d>>,
) {
    for (camera, chase) in &cameras {
        if effects.is_changed() || chase.is_added() {
            dress(&mut commands.entity(camera), *effects);
        }
    }
}

/// Bevy adds the depth and normal passes that an effect needs, but leaves them
/// behind when it goes. The normal pass must stay beside the depth pass, because
/// Bevy draws depth alone without a fragment shader and a LOD crossfade would
/// then hide what is behind it.
///
/// Play leaves two-phase occlusion culling off: in the plaza it costs more than
/// it saves. Render QA adds it on the next frame for its own cases. It reads the
/// depth pass, and wgpu rejects a frame with culling alone, so it goes here too.
fn dress(camera: &mut EntityCommands, effects: Effects) {
    camera.remove::<(
        ScreenSpaceAmbientOcclusion,
        ContactShadows,
        VolumetricFog,
        DepthPrepass,
        NormalPrepass,
        OcclusionCulling,
    )>();
    if effects.occlusion {
        camera.insert(ScreenSpaceAmbientOcclusion {
            quality_level: ScreenSpaceAmbientOcclusionQualityLevel::High,
            ..default()
        });
    }
    if effects.contact {
        camera.insert(ContactShadows::default());
    }
    if effects.glow {
        camera.insert(VolumetricFog {
            // The scene already has its ambient light and its distance fog.
            ambient_intensity: 0.,
            step_count: GLOW_STEPS,
            ..default()
        });
    }
    if effects.occlusion || effects.contact {
        camera.insert((DepthPrepass, NormalPrepass));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Valley,
        atmosphere::{PAPER_M, lamp_sites},
        facade::tests::bundles,
        street,
    };
    use bevy::render::view::NoIndirectDrawing;

    #[test]
    fn levels_parse_and_f9_swaps_them() {
        assert_eq!(Detail::parse("full"), Some(Detail::Full));
        assert_eq!(Detail::parse("low"), Some(Detail::Low));
        assert_eq!(Detail::parse("Low"), None);

        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>()
            .insert_resource(Detail::Low);
        controls(&mut app);
        let camera = app
            .world_mut()
            .spawn((
                Camera3d::default(),
                Chase {
                    yaw: 0.,
                    distance: 4.,
                },
            ))
            .id();
        let mut worn = |press: bool| {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.reset_all();
            if press {
                keys.press(KeyCode::F9);
            }
            app.update();
            let camera = app.world().entity(camera);
            [
                camera.contains::<ScreenSpaceAmbientOcclusion>(),
                camera.contains::<ContactShadows>(),
                camera.contains::<VolumetricFog>(),
                camera.contains::<DepthPrepass>(),
                camera.contains::<NormalPrepass>(),
                // Off at both levels.
                !camera.contains::<OcclusionCulling>(),
            ]
        };
        let low = [false, false, false, false, false, true];
        assert_eq!(worn(false), low, "the command line level");
        assert_eq!(worn(true), [true; 6]);
        assert_eq!(worn(false), [true; 6], "nothing changes without the key");
        assert_eq!(worn(true), low);
    }

    /// Bevy samples the depth texture for culling, but only makes it readable
    /// on a camera with the depth pass. wgpu rejects the frame otherwise.
    #[test]
    fn a_new_level_never_leaves_culling_without_the_depth_pass() {
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>()
            .insert_resource(Detail::Full);
        controls(&mut app);
        let chase = Chase {
            yaw: 0.,
            distance: 4.,
        };
        let camera = app.world_mut().spawn((Camera3d::default(), chase)).id();
        app.update();
        let mut worn = |effects: Effects| {
            // As render QA leaves the camera after a culled case.
            app.world_mut().entity_mut(camera).insert(OcclusionCulling);
            app.insert_resource(effects);
            app.update();
            let camera = app.world().entity(camera);
            assert!(!camera.contains::<NoIndirectDrawing>());
            assert!(!camera.contains::<OcclusionCulling>(), "{effects:?}");
            [
                camera.contains::<DepthPrepass>(),
                camera.contains::<NormalPrepass>(),
            ]
        };
        let only = |occlusion, contact, glow| Effects {
            occlusion,
            contact,
            glow,
        };
        for (effects, prepass) in [
            (Effects::FULL, true),
            (Effects::NONE, false),
            (only(true, false, false), true),
            (only(false, true, false), true),
            // The glow needs no pass, so it does not pay for one.
            (only(false, false, true), false),
            (Effects::FULL, true),
        ] {
            assert_eq!(worn(effects), [prepass; 2], "{effects:?}");
        }
    }

    #[test]
    fn a_glow_is_densest_at_the_flame_and_gone_at_its_box() {
        let image = puff();
        let cells = image.data.as_ref().unwrap();
        let n = MIST_CELLS as usize;
        assert_eq!(cells.len(), n.pow(3));
        let cell = |x: usize, y: usize, z: usize| cells[(z * n + y) * n + x];
        assert!(cell(n / 2, n / 2, n / 2) > 250);
        for i in 0..n {
            for j in 0..n {
                for side in [0, n - 1] {
                    assert_eq!(cell(side, i, j), 0);
                    assert_eq!(cell(i, side, j), 0);
                    assert_eq!(cell(i, j, side), 0);
                }
            }
        }
    }

    /// Fog has no shadow of its own beyond the walls, so a glow may touch a
    /// house front but must end inside the house.
    #[test]
    fn no_glow_reaches_through_a_house() {
        let mut lit = 0;
        for bundle in bundles() {
            let region = &bundle.region;
            let seed = region.id.seed;
            let valley = Valley::new(region);
            let centre = Vec3::from_array(region.settlement.centre.metres());
            let posts = lamp_sites(&valley, centre)
                .into_iter()
                .map(|(foot, _)| foot.transform_point(PAPER_M));
            let props = street::dress(&valley, region);
            let lamps: Vec<_> = posts.chain(street::lights(&props)).collect();
            lit += lamps.len();
            for house in &valley.houses {
                let [width, _, depth] = house.size_mm.map(|mm| mm as f32 / 1000.);
                let half = Vec2::new(width, depth) / 2.;
                let base = Vec3::from_array(house.base.metres()).xz();
                for lamp in &lamps {
                    let out = (lamp.xz() - base).abs() - half;
                    let gap = out.max_element();
                    assert!(gap > 0., "seed {seed}: a lamp inside {:?}", house.kind);
                    assert!(GLOW_M - gap < width.min(depth), "seed {seed}: {gap}");
                }
            }
        }
        assert!(lit > 128, "{lit}");
    }
}
