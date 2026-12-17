use super::Valley;
use bevy::{light::NotShadowCaster, mesh::VertexAttributeValues, prelude::*};
use bevy_symbios_ground::HeightMapMeshBuilder;
use elnath_core::BuildingKind;
use std::f32::consts::{FRAC_PI_4, TAU};

type Paint = Handle<StandardMaterial>;

fn piece(mesh: &Handle<Mesh>, mat: &Paint, at: Vec3, size: Vec3) -> impl Bundle {
    (
        Mesh3d(mesh.clone()),
        MeshMaterial3d(mat.clone()),
        Transform::from_translation(at).with_scale(size),
    )
}

pub fn spawn(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    valley: &Valley,
    centre: Vec3,
    weights: &[[u8; 4]],
) {
    let mut terrain = HeightMapMeshBuilder::new().build(&valley.ground);
    let colors: Vec<_> = weights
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
            let lane = (p.abs() - Vec2::splat(5.)).abs();
            let path = (1.8 - lane.min_element()).clamp(0., 1.)
                * (19. - p.abs().max_element()).clamp(0., 1.);
            // A tended green around the homes, fading back to the local biome.
            let meadow = (25. - p.abs().max_element()).clamp(0., 5.) / 5.;
            biome
                .lerp(Vec3::new(0.17, 0.40, 0.07), meadow * 0.89)
                .lerp(Vec3::new(0.62, 0.39, 0.19), path)
                .extend(1.)
                .to_array()
        })
        .collect();
    terrain.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    commands.spawn((
        Mesh3d(meshes.add(terrain)),
        MeshMaterial3d(materials.add(StandardMaterial::default())),
    ));

    let ball = meshes.add(Sphere::new(1.).mesh().ico(1).unwrap());
    sky(commands, meshes, materials, centre, &ball);

    let mut paint = |rgb: u32| {
        let [_, r, g, b] = rgb.to_be_bytes();
        materials.add(StandardMaterial {
            base_color: Color::srgb_u8(r, g, b),
            perceptual_roughness: 0.95,
            ..default()
        })
    };
    let wood = paint(0x60394a);
    let plaster = paint(0xffe0b5);
    let brick = paint(0xbf6a4d);
    let tile = paint(0x35798e);
    let slate = paint(0x414364);
    let amber = paint(0xffb244);
    let petals = [0xe5618c, 0xff99b0, 0xffc6d0].map(&mut paint);
    let greens = [0x21665a, 0x368969, 0x71ac61].map(&mut paint);
    let cube = meshes.add(Cuboid::default());
    let roof = meshes.add(
        ConicalFrustum {
            radius_top: 0.22,
            radius_bottom: std::f32::consts::FRAC_1_SQRT_2,
            height: 1.,
        }
        .mesh()
        .resolution(4),
    );
    for house in &valley.houses {
        let base = Vec3::from_array(house.base.metres());
        let Vec3 { x: w, y: h, z: d } = Vec3::from_array(house.size_mm.map(|mm| mm as f32 / 1000.));
        let forge = house.kind == BuildingKind::Forge;
        let tiles = if forge { &slate } else { &tile };
        let mut block = |mat, x, y, z, width, height, depth| {
            commands.spawn(piece(
                &cube,
                mat,
                base + Vec3::new(x, y, z),
                Vec3::new(width, height, depth),
            ));
        };
        block(
            if forge { &brick } else { &plaster },
            0.,
            h / 2.,
            0.,
            w,
            h,
            d,
        );
        block(&slate, 0., -0.74, 0., w + 0.14, 2., d + 0.14);
        block(&wood, 0., h - 0.08, 0., w + 0.78, 0.23, d + 0.78);
        block(&wood, 0., 2.47, 0., w + 0.06, 0.16, d + 0.06);
        block(&wood, 0., 1.1, d / 2., 1.32, 2.2, 0.19);
        block(&brick, 0., 1.04, d / 2. + 0.1, 1., 2., 0.05);
        block(&amber, 0.35, 1., d / 2. + 0.17, 0.09, 0.09, 0.09);
        block(tiles, 0., 2.28, d / 2. + 0.29, 1.8, 0.16, 0.93);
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
        commands.spawn((
            Mesh3d(roof.clone()),
            MeshMaterial3d(tiles.clone()),
            Transform::from_translation(base + Vec3::Y * (h + 0.81))
                .with_rotation(Quat::from_rotation_y(FRAC_PI_4))
                .with_scale(Vec3::new(w + 1.18, 1.75, d + 1.18)),
        ));
    }

    // Low blossoms border the paths, leaving the walking lanes open.
    for i in 0..180 {
        let angle = i as f32 * 2.4;
        let offset = Vec2::from_angle(angle) * (11. + (i % 11) as f32);
        let lane = (offset.abs() - Vec2::splat(5.)).abs();
        let xz = centre.xz() + offset;
        if lane.min_element() < 1.65 || !valley.clear(xz) {
            continue;
        }
        let base = valley.point(xz);
        for j in 0..3 {
            let pos = base
                + Vec3::new(
                    0.22 * (j as f32 - 1.),
                    0.03,
                    0.13 * (angle + j as f32).sin(),
                );
            commands.spawn(piece(&ball, &greens[j], pos, Vec3::new(0.21, 0.14, 0.18)));
            let bloom = if i % 2 == 0 { &amber } else { &petals[j] };
            commands.spawn(piece(
                &ball,
                bloom,
                pos + Vec3::Y * 0.14,
                Vec3::splat(0.077),
            ));
        }
    }

    // A ring of flowering trees around the settlement, with evergreens beyond.
    let width = (valley.ground.width() - 1) as f32 * valley.ground.scale();
    for i in 0..82 {
        let theta = i as f32 * 2.4;
        let radius = 16.5 + (i % 4) as f32 + (i / 13) as f32 * 6.;
        let offset = Vec2::from_angle(theta) * radius;
        // Keep the southern approach clear for the traveler and chase camera.
        if offset.x.abs() < 10. && (12.0..30.0).contains(&offset.y) {
            continue;
        }
        let xz = centre.xz() + offset;
        if xz.min_element() < 1. || xz.max_element() > width - 1. || !valley.clear(xz) {
            continue;
        }
        let base = valley.point(xz);
        let canopy = if i % 3 == 0 || i < 13 {
            &petals
        } else {
            &greens
        };
        let height = 3.5 + (i % 5) as f32 * 0.54;
        commands.spawn(piece(
            &cube,
            &wood,
            base + Vec3::Y * height * 0.45,
            Vec3::new(0.4, height, 0.42),
        ));
        for (j, offset) in [
            Vec3::new(-0.85, 0., 0.),
            Vec3::new(0.88, 0.42, 0.3),
            Vec3::new(0., 1.38, 0.),
        ]
        .into_iter()
        .enumerate()
        {
            commands.spawn(piece(
                &ball,
                &canopy[j],
                base + Vec3::Y * height + offset,
                Vec3::new(2., 1.38, 1.91),
            ));
        }
    }
}

fn sky(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    centre: Vec3,
    ball: &Handle<Mesh>,
) {
    commands.insert_resource(GlobalAmbientLight {
        color: Color::srgb(0.84, 0.89, 1.),
        brightness: 490.,
        ..default()
    });
    commands.spawn((
        DirectionalLight {
            illuminance: 12000.,
            color: Color::srgb(1., 0.92, 0.82),
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(-5., 8., 4.).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    let mut dome = Sphere::new(1.).mesh().uv(48, 48);
    if let Some(VertexAttributeValues::Float32x3(points)) = dome.attribute(Mesh::ATTRIBUTE_POSITION)
    {
        let colors: Vec<_> = points
            .iter()
            .map(|p| {
                Vec3::new(0.72, 0.9, 1.)
                    .lerp(Vec3::new(0.056, 0.37, 0.94), (p[1] * 2.7).clamp(0., 1.))
                    .extend(1.)
                    .to_array()
            })
            .collect();
        dome.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    }
    let sky = materials.add(StandardMaterial {
        unlit: true,
        fog_enabled: false,
        cull_mode: None,
        ..default()
    });
    commands.spawn((
        piece(&meshes.add(dome), &sky, centre, Vec3::splat(320.)),
        NotShadowCaster,
    ));
    for i in 0..15 {
        let offset = Vec2::from_angle(i as f32 * TAU / 15.) * 115.;
        let p = centre + Vec3::new(offset.x, 14. + (i % 4) as f32 * 4., offset.y);
        for j in [-1., 0., 1.] {
            commands.spawn((
                piece(
                    ball,
                    &sky,
                    p + Vec3::new(7. * j, 2. - j * j * 2., 0.),
                    Vec3::new(9., 3., 7.),
                ),
                NotShadowCaster,
            ));
        }
    }
}
