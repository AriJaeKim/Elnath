use super::{Valley, paint::Paint};
use bevy::{
    light::{CascadeShadowConfig, CascadeShadowConfigBuilder, NotShadowCaster},
    prelude::*,
};
use bevy_symbios_ground::HeightMapMeshBuilder;
use elnath_core::{BuildingKind, Region};
use elnath_sim::{TimeOfDay, Weather, WorldClock};
use std::f32::consts::FRAC_PI_4;

// Built alongside the rendered planes on every region change. Keep these
// presentation offsets out of the terrain used by simulation and jumping.
#[derive(Resource, Default)]
pub(crate) struct Paving {
    slabs: Vec<(Rect, f32)>,
    pool: Vec<(Circle, Vec3)>,
}

impl Paving {
    pub(crate) fn slab(&mut self, centre: Vec3, size: Vec2) {
        self.slabs
            .push((Rect::from_center_size(centre.xz(), size), centre.y));
    }

    pub(crate) fn height(&self, xz: Vec2, terrain: f32) -> f32 {
        let mut top = terrain;
        for (rect, y) in &self.slabs {
            if rect.contains(xz) {
                top = top.max(*y);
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

fn piece(mesh: &Handle<Mesh>, mat: &Handle<Paint>, at: Vec3, size: Vec3) -> impl Bundle {
    (
        crate::RegionVisual,
        Mesh3d(mesh.clone()),
        MeshMaterial3d(mat.clone()),
        Transform::from_translation(at).with_scale(size),
    )
}

pub fn spawn(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<Paint>,
    valley: &Valley,
    centre: Vec3,
    region: &Region,
) {
    let mut terrain = HeightMapMeshBuilder::new().build(&valley.ground);
    let colors: Vec<_> = region
        .biome_weights
        .iter()
        .enumerate()
        .map(|(i, pixel)| {
            let [grass, dirt, rock, snow] = pixel.map(|v| f32::from(v) / 255.);
            let biome = grass * Vec3::new(0.27, 0.53, 0.116)
                + dirt * Vec3::new(0.55, 0.37, 0.16)
                + rock * Vec3::new(0.25, 0.28, 0.33)
                + snow * Vec3::new(0.82, 0.92, 1.);
            let side = valley.ground.width();
            let p = Vec2::new((i % side) as f32, (i / side) as f32) * valley.ground.scale()
                - centre.xz();
            let meadow = (25. - p.abs().max_element()).clamp(0., 5.) / 5.;
            biome
                .lerp(Vec3::new(0.24, 0.48, 0.099), meadow * 0.85)
                .extend(1.)
                .to_array()
        })
        .collect();
    terrain.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    commands.spawn((
        crate::RegionVisual,
        Mesh3d(meshes.add(terrain)),
        MeshMaterial3d(materials.add(Paint::MEADOW)),
    ));

    sky(commands, meshes, materials, centre);

    crate::garden::plant(commands, meshes, materials, valley, region);
    let sandstone = materials.add(Paint::PAVERS.tinted(0xf9d8a3));
    let thatch = materials.add(Paint::ROOF.tinted(0xd45743));
    let tile = materials.add(Paint::ROOF.tinted(0x247b93));
    let plaster = materials.add(Paint::PLASTER.tinted(0xffe0b5));
    let brick = materials.add(Paint::PAVERS.tinted(0xbf6a4d));
    let lane = materials.add(Paint::PAVERS.tinted(0xe7b97e));
    let mut paint = |rgb| materials.add(Paint::solid(rgb));
    let leaf = paint(0x4d9660);
    let shutter = paint(0x248987);
    let trim = paint(0xffcf7d);
    let wood = paint(0x653446);

    let slate = paint(0x414364);
    let amber = paint(0xffc35d);

    let plane = meshes.add(Plane3d::default().mesh().size(1., 1.));
    let mut surfaces = Paving::default();
    for (i, paving) in region
        .settlement
        .roads
        .iter()
        .chain(&region.settlement.plaza)
        .enumerate()
    {
        let plaza = i == region.settlement.roads.len();
        let [w, d] = paving.size_xz_mm.map(|mm| mm as f32 / 1000.);
        let at = Vec3::from_array(paving.centre.metres()) + Vec3::Y * (0.012 + i as f32 * 0.002);
        for (material, centre, size) in [
            (&lane, at, Vec2::new(w, d)),
            (
                &sandstone,
                at + Vec3::Y * 0.001,
                Vec2::new(w - 0.32, d - 0.32),
            ),
        ] {
            surfaces.slab(centre, size);
            commands.spawn(piece(
                &plane,
                material,
                centre,
                Vec3::new(size.x, 1., size.y),
            ));
        }
        if plaza {
            // A shallow tiled pool sits flush with the walkable plaza.
            let pool = at + Vec3::Y * 0.008;
            for (radius, mat, lift) in [(1.9, &tile, 0.), (1.82, &amber, 0.003)] {
                let centre = pool + Vec3::Y * lift;
                let disk = Circle::new(radius);
                surfaces.pool.push((disk, centre));
                commands.spawn((
                    crate::RegionVisual,
                    Mesh3d(meshes.add(disk.mesh().resolution(80))),
                    MeshMaterial3d(mat.clone()),
                    Transform::from_translation(centre)
                        .with_rotation(Quat::from_rotation_x(-2. * FRAC_PI_4)),
                ));
            }
            let water = pool + Vec3::Y * 0.006;
            let disk = Circle::new(1.76);
            surfaces.pool.push((disk, water));
            commands.spawn((
                crate::RegionVisual,
                Mesh3d(meshes.add(crate::garden::pool(disk.radius))),
                MeshMaterial3d(materials.add(Paint::WATER)),
                Transform::from_translation(water),
                NotShadowCaster,
            ));
        }
    }
    commands.insert_resource(surfaces);
    let cube = meshes.add(Cuboid::default());
    let flowers = meshes.add(crate::garden::flower_box());
    let bloom = materials.add(Paint::MEADOW);
    let roof = meshes.add(crate::garden::gable());
    for house in &valley.houses {
        let base = Vec3::from_array(house.base.metres());
        let Vec3 { x: w, y: _, z: d } = Vec3::from_array(house.size_mm.map(|mm| mm as f32 / 1000.));
        let forge = house.kind == BuildingKind::Forge;
        let tiles = if forge { &slate } else { &tile };
        let mut h = 0.;
        for layer in &house.layers {
            let height = layer.height_mm as f32 / 1000.;
            match layer.mesh.as_str() {
                "thatched_gable" | "tile_roof" => {
                    let mat = if layer.mesh == "tile_roof" {
                        &tile
                    } else {
                        &thatch
                    };
                    commands.spawn((
                        crate::RegionVisual,
                        Mesh3d(roof.clone()),
                        MeshMaterial3d(mat.clone()),
                        Transform::from_translation(base + Vec3::Y * h).with_scale(Vec3::new(
                            w + 1.25,
                            height,
                            d + 1.25,
                        )),
                    ));
                }
                _ => {
                    let mat = if layer.mesh == "smithy" {
                        &brick
                    } else {
                        &plaster
                    };
                    commands.spawn(piece(
                        &cube,
                        mat,
                        base + Vec3::Y * (h + height / 2.),
                        Vec3::new(w, height, d),
                    ));
                    commands.spawn(piece(
                        &cube,
                        &wood,
                        base + Vec3::Y * h,
                        Vec3::new(w + 0.08, 0.15, d + 0.08),
                    ));
                    h += height;
                }
            }
        }
        let peak = house.size_mm[1] as f32 / 1000.;
        for sign in [-1., 1.] {
            commands.spawn(piece(
                &flowers,
                &bloom,
                base + Vec3::new(sign * w * 0.31, 0.78, d / 2. + 0.24),
                Vec3::ONE,
            ));
            // Cross braces beneath the long eave.
            let post = base + Vec3::new(sign * (w * 0.5 - 0.45), h - 0.38, d * 0.5 + 0.038);
            commands.spawn((
                crate::RegionVisual,
                Mesh3d(cube.clone()),
                MeshMaterial3d(wood.clone()),
                Transform::from_translation(post)
                    .with_rotation(Quat::from_rotation_z(sign * 0.82))
                    .with_scale(Vec3::new(0.13, 1.04, 0.083)),
            ));
        }
        let mut block = |mat, x, y, z, width, height, depth| {
            commands.spawn(piece(
                &cube,
                mat,
                base + Vec3::new(x, y, z),
                Vec3::new(width, height, depth),
            ));
        };
        block(&wood, 0., peak, 0., 0.28, 0.2, d + 1.54);
        block(&trim, 0., peak + 0.09, 0., 0.14, 0.046, d + 1.56);
        block(
            &wood,
            0.,
            (peak + h) * 0.5,
            d / 2. + 0.63,
            0.14,
            peak - h,
            0.1,
        );
        block(&slate, 0., -0.74, 0., w + 0.14, 2., d + 0.14);
        block(&wood, 0., h - 0.08, 0., w + 0.78, 0.23, d + 0.78);
        block(&wood, 0., 2.47, 0., w + 0.06, 0.16, d + 0.06);
        block(&wood, 0., 1.1, d / 2., 1.32, 2.2, 0.19);
        block(&brick, 0., 1.04, d / 2. + 0.1, 1., 2., 0.05);
        block(&amber, 0.35, 1., d / 2. + 0.17, 0.09, 0.09, 0.09);
        block(tiles, 0., 2.28, d / 2. + 0.29, 1.8, 0.16, 0.93);
        block(&trim, 0., 2.21, d / 2. + 0.77, 1.82, 0.055, 0.05);
        for side in [-1., 1.] {
            block(&wood, side * 0.37, 0.57, d / 2. + 0.13, 0.23, 0.073, 0.044);
            block(&wood, side * 0.37, 1.72, d / 2. + 0.13, 0.23, 0.073, 0.044);
        }
        let lamp_x = 0.84;
        block(&wood, lamp_x, 2.02, d / 2. + 0.54, 0.045, 0.4, 0.045);
        block(&wood, lamp_x, 1.91, d / 2. + 0.54, 0.28, 0.07, 0.28);
        block(&amber, lamp_x, 1.73, d / 2. + 0.54, 0.22, 0.31, 0.22);
        block(&wood, lamp_x, 1.55, d / 2. + 0.54, 0.26, 0.07, 0.26);
        let porch = base + Vec3::Z * (d / 2. + 0.9);
        let rise = (base.y + 0.26 - valley.point(porch.xz()).y).max(0.);
        for step in 0..3 {
            let top = 0.26 - step as f32 * rise / 3.;
            block(
                &wood,
                0.,
                top - 0.54,
                d / 2. + 0.16 + 0.29 * step as f32,
                1.55,
                1.08,
                0.3,
            );
        }
        for sign in [-1., 1.] {
            let x = sign * (w / 2. - 0.09);
            for z in [-d / 2., d / 2.] {
                block(&wood, x, h / 2., z, 0.23, h, 0.21);
            }
            for y in [1.46, 3.96] {
                if y + 0.62 > h {
                    continue;
                }
                let x = sign * w * 0.31;
                for side in [-1., 1.] {
                    block(
                        &shutter,
                        x + side * 0.666,
                        y,
                        d / 2. + 0.06,
                        0.25,
                        1.14,
                        0.08,
                    );
                }
                block(&leaf, x, y - 0.52, d / 2. + 0.18, 1.11, 0.14, 0.33);
                block(&wood, x, y - 0.64, d / 2. + 0.17, 1.24, 0.16, 0.4);
                block(&wood, x, y, d / 2., 1.07, 1.21, 0.15);
                block(&amber, x, y, d / 2. + 0.08, 0.86, 0.99, 0.04);
                block(&wood, x, y, d / 2. + 0.11, 0.07, 1., 0.04);
                block(&wood, x, y, d / 2. + 0.11, 0.87, 0.07, 0.04);
                block(&wood, sign * w / 2., y, 0., 0.14, 1.26, 2.2);
                block(&amber, sign * (w / 2. + 0.08), y, 0., 0.06, 1., 1.94);
                block(&wood, sign * (w / 2. + 0.12), y, 0., 0.05, 1., 0.1);
            }
        }
        if forge {
            block(&brick, w * 0.28, h + 0.74, -1., 0.85, 3.3, 0.85);
            block(&wood, w * 0.28, h + 2.4, -1., 1.1, 0.29, 1.1);
        }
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
            ..default()
        },
        Transform::from_xyz(-5., 8., 4.).looking_at(Vec3::ZERO, Vec3::Y),
        cascades(),
    ));

    let dome = meshes.add(Sphere::new(320.).mesh().uv(32, 16));
    commands.spawn((
        piece(&dome, &materials.add(Paint::SKY), centre, Vec3::ONE),
        NotShadowCaster,
    ));
}

// View-space metres. The first cascade covers the traveler at the default
// boom and the nearby plaza. The last one ends just past the far fog.
const NEAR_SHADOW_M: f32 = 6.;
const FAR_SHADOW_M: f32 = 80.;

fn cascades() -> CascadeShadowConfig {
    CascadeShadowConfigBuilder {
        first_cascade_far_bound: NEAR_SHADOW_M,
        maximum_distance: FAR_SHADOW_M,
        ..default()
    }
    .build()
}

// Linear RGB. The custom world shader also reads the camera fog colour,
// so the painted sky and terrain share the VRMs' changing light.
fn palette(clock: WorldClock) -> (Vec3, Vec3, f32) {
    let (haze, sun, lux) = match clock.time {
        TimeOfDay::Dawn => (
            Vec3::new(0.78, 0.58, 0.74),
            Vec3::new(1., 0.73, 0.58),
            11500.,
        ),
        TimeOfDay::Morning => (
            Vec3::new(0.62, 0.78, 0.95),
            Vec3::new(1., 0.86, 0.72),
            14000.,
        ),
        TimeOfDay::Midday => (Vec3::new(0.54, 0.79, 1.), Vec3::new(1., 0.9, 0.82), 15500.),
        TimeOfDay::Dusk => (Vec3::new(0.68, 0.32, 0.42), Vec3::new(1., 0.49, 0.3), 8400.),
        TimeOfDay::Night => (
            Vec3::new(0.055, 0.085, 0.23),
            Vec3::new(0.45, 0.58, 1.),
            3200.,
        ),
    };
    let cloud = match clock.weather {
        Weather::Clear => 0.,
        Weather::Breeze => 0.12,
        Weather::Rain => 0.55,
        Weather::Storm => 0.85,
    };
    let overcast = Vec3::new(0.28, 0.35, 0.49) * haze.max_element();
    (
        haze.lerp(overcast, cloud),
        sun.lerp(Vec3::new(0.62, 0.76, 1.), cloud),
        lux * (1. - 0.6 * cloud),
    )
}

// Linear HDR colors for the shadow and sun sides of the skinned silhouette.
#[derive(Resource, Default, Clone, Copy, PartialEq)]
pub struct RimLight {
    pub fill: Vec3,
    pub key: Vec3,
}

impl RimLight {
    fn at(clock: WorldClock) -> Self {
        let (fill, key) = match clock.time {
            TimeOfDay::Dawn => ([0.62, 0.2, 0.36], [2.05, 1.02, 0.34]),
            TimeOfDay::Morning => ([0.2, 0.38, 0.92], [1.72, 1.26, 0.7]),
            TimeOfDay::Midday => ([0.07, 0.32, 0.86], [0.36, 1.52, 2.02]),
            TimeOfDay::Dusk => ([0.2, 0.07, 0.92], [2.02, 0.2, 1.02]),
            TimeOfDay::Night => ([0.08, 0.08, 0.42], [0.46, 0.72, 1.56]),
        };
        // Wet air lifts the sun side more than the shadow side.
        let (fill_gain, key_gain) = match clock.weather {
            Weather::Clear => (1., 1.),
            Weather::Breeze => (1., 1.04),
            Weather::Rain => (1.05, 1.22),
            Weather::Storm => (0.92, 1.3),
        };
        Self {
            fill: Vec3::from(fill) * fill_gain,
            key: Vec3::from(key) * key_gain,
        }
    }
}

pub fn lighting(
    sky: Res<crate::atmosphere::Sky>,
    (mut light, mut fog): (Single<&mut DirectionalLight>, Single<&mut DistanceFog>),
    mut ambient: ResMut<GlobalAmbientLight>,
    mut previous: Local<Option<(TimeOfDay, Weather)>>,
    mut rim: ResMut<RimLight>,
) {
    let clock = sky.0;
    let phase = (clock.time, clock.weather);
    if *previous == Some(phase) && !light.is_added() {
        return;
    }
    *previous = Some(phase);
    rim.set_if_neq(RimLight::at(clock));
    let (haze, sun, lux) = palette(clock);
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
}
