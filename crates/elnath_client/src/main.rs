//! Native preview of the same region exported by the offline CLI.
use bevy::prelude::*;
use bevy_symbios_ground::{HeightMap, HeightMapMeshBuilder};
use bevy_vrm1::prelude::VrmPlugin;
use elnath_core::{BuildingKind, RegionId};
use leafwing_input_manager::prelude::*;

#[derive(Actionlike, PartialEq, Eq, Clone, Copy, Hash, Debug, Reflect)]
enum ViewAction {
    OrbitLeft,
    OrbitRight,
}

#[derive(Component)]
struct Focus(Vec3);

fn main() {
    App::new()
        .add_plugins((
            DefaultPlugins,
            VrmPlugin,
            InputManagerPlugin::<ViewAction>::default(),
        ))
        .add_systems(Startup, setup)
        .add_systems(Update, orbit)
        .run();
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let bundle = elnath_worldgen::generate(RegionId {
        seed: 42,
        x: 0,
        z: 0,
    })
    .expect("built-in preview region must generate");
    let region = bundle.region;
    let side = usize::from(region.side);
    let mut ground = HeightMap::new(side, side, region.spacing_mm as f32 / 1000.);
    for (dst, mm) in ground.data_mut().iter_mut().zip(region.heights_mm) {
        *dst = mm as f32 / 1000.;
    }
    let mut terrain = HeightMapMeshBuilder::new().build(&ground);
    let colors: Vec<[f32; 4]> = region
        .biome_weights
        .iter()
        .map(|pixel| {
            let [grass, dirt, rock, snow] = pixel.map(|v| f32::from(v) / 255.);
            let color = grass * Vec3::new(0.22, 0.50, 0.12)
                + dirt * Vec3::new(0.47, 0.31, 0.17)
                + rock * Vec3::new(0.25, 0.28, 0.33)
                + snow * Vec3::new(0.82, 0.92, 1.);
            color.extend(1.).to_array()
        })
        .collect();
    terrain.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    commands.spawn((
        Mesh3d(meshes.add(terrain)),
        MeshMaterial3d(materials.add(StandardMaterial::default())),
    ));
    for building in region.settlement.buildings {
        let color = match building.kind {
            BuildingKind::Cottage => Color::srgb(0.91, 0.72, 0.48),
            BuildingKind::Forge => Color::srgb(0.65, 0.28, 0.22),
        };
        let size = Vec3::from_array(building.size_mm.map(|mm| mm as f32 / 1000.));
        let base = Vec3::from_array(building.base.metres());
        commands.spawn((
            Mesh3d(meshes.add(Cuboid::from_size(size))),
            MeshMaterial3d(materials.add(color)),
            Transform::from_translation(base + Vec3::Y * size.y * 0.5),
        ));
    }
    commands.spawn((
        DirectionalLight::default(),
        Transform::from_xyz(3., 5., 2.).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    let focus = Vec3::from_array(region.settlement.centre.metres());
    commands.spawn((
        Camera3d::default(),
        Focus(focus),
        Transform::from_translation(focus + Vec3::new(24., 28., 32.)).looking_at(focus, Vec3::Y),
        InputMap::new([
            (ViewAction::OrbitLeft, KeyCode::KeyA),
            (ViewAction::OrbitRight, KeyCode::KeyD),
        ]),
    ));
}

fn orbit(time: Res<Time>, camera: Single<(&ActionState<ViewAction>, &Focus, &mut Transform)>) {
    let (actions, focus, mut transform) = camera.into_inner();
    let direction = i8::from(actions.pressed(&ViewAction::OrbitRight))
        - i8::from(actions.pressed(&ViewAction::OrbitLeft));
    transform.rotate_around(
        focus.0,
        Quat::from_rotation_y(f32::from(direction) * time.delta_secs()),
    );
}
