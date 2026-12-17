//! Shared, vertex-painted meshes for grounded scatter and flowering street trees.
use super::Valley;
use bevy::{asset::RenderAssetUsages, mesh::PrimitiveTopology, prelude::*};
use elnath_core::{Biome, Region};
use std::f32::consts::TAU;

#[derive(Default)]
struct Brush {
    positions: Vec<[f32; 3]>,
    colors: Vec<[f32; 4]>,
}

impl Brush {
    fn triangle(&mut self, points: [Vec3; 3], rgb: u32) {
        let [_, r, g, b] = rgb.to_be_bytes();
        self.positions.extend(points.map(|p| p.to_array()));
        self.colors
            .extend([Color::srgb_u8(r, g, b).to_linear().to_f32_array(); 3]);
    }

    fn finish(self) -> Mesh {
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, self.positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, self.colors);
        mesh.compute_flat_normals();
        mesh
    }

    // Tapered branch or scalloped tier of leaves. The end rings are perpendicular to the stem.
    fn tier(&mut self, a: Vec3, b: Vec3, lo: f32, hi: f32, rgb: u32) {
        let axis = Quat::from_rotation_arc(Vec3::Y, (b - a).normalize());
        let rim = |i: usize| {
            let theta = TAU * (i % 14) as f32 / 14.;
            axis * Vec3::new(theta.sin(), 0., theta.cos()) * if i % 2 == 0 { 1. } else { 0.81 }
        };
        for i in 0..14 {
            let (u, v) = (rim(i), rim(i + 1));
            self.triangle([a + u * lo, a + v * lo, b + u * hi], rgb);
            if hi > 0. {
                self.triangle([a + v * lo, b + v * hi, b + u * hi], rgb);
            }
        }
    }
}

fn tree(fir: bool) -> Mesh {
    let mut brush = Brush::default();
    let bark = 0x65394c;
    brush.tier(Vec3::NEG_Y * 0.1, Vec3::Y * 3.7, 0.24, 0.065, bark);
    if fir {
        for (i, color) in [0x165552, 0x22816a, 0x64b177, 0xc9eac7]
            .into_iter()
            .enumerate()
        {
            let base = Vec3::Y * (1. + i as f32 * 0.91);
            brush.tier(
                base,
                base + Vec3::Y * 2.1,
                1.78 - i as f32 * 0.32,
                0.,
                color,
            );
        }
    } else {
        for i in 0..8 {
            let a = i as f32 * 2.4;
            let stem = Vec3::Y * (1.85 + i as f32 * 0.26);
            let tip =
                stem + Vec3::Y * 1.13 + Vec3::new(a.cos(), 0., a.sin()) * (1.68 - i as f32 * 0.19);
            brush.tier(stem, tip, 0.112, 0.043, bark);
            let mid = tip + Vec3::Y * 0.34;
            // Uneven clusters break up the silhouette of the blossom canopy.
            for j in 0..13 {
                let theta = j as f32 * 2.4 + a;
                let r = (j as f32 / 13.).sqrt();
                let center = mid + Vec3::new(theta.sin() * r, 0.56 - r * r, theta.cos() * r);
                let size = 0.45 + 0.15 * theta.sin().abs();
                let color = if j < 5 {
                    0xffc9cf
                } else if j < 10 {
                    0xff8bac
                } else {
                    0xf47299
                };
                brush.tier(center - Vec3::Y * 0.34, center, 0.035, size, 0xd65c83);
                brush.tier(center, center + Vec3::Y * 0.29, size, size * 0.76, color);
                brush.tier(
                    center + Vec3::Y * 0.29,
                    center + Vec3::Y * 0.43,
                    size * 0.76,
                    0.,
                    0xffc8cd,
                );
            }
        }
    }
    brush.finish()
}

fn tuft(palette: [u32; 3]) -> Mesh {
    let mut brush = Brush::default();
    for i in 0..64 {
        let angle = i as f32 * 2.4;
        let lean = Vec3::new(angle.cos(), 0., angle.sin());
        let foot = lean * (i as f32 / 80.) - Vec3::Y * 0.053;
        let edge = lean.cross(Vec3::Y) * 0.054;
        let tip = foot + lean * 0.21 + Vec3::Y * (0.18 + 0.041 * (i % 7) as f32);
        brush.triangle([foot - edge, foot + edge, tip], palette[i % 3]);
        if i % 7 == 0 {
            for j in 0..5 {
                let t = j as f32 * TAU / 5.;
                let petal = Vec3::new(t.cos(), 0., t.sin()) * 0.085;
                brush.triangle(
                    [
                        tip,
                        tip + petal + Vec3::Y * 0.052,
                        tip + petal.cross(Vec3::Y) * 0.84,
                    ],
                    0xffe588,
                );
            }
        }
    }
    brush.finish()
}

fn water(region: &Region) -> Option<Mesh> {
    let mut brush = Brush::default();
    let side = usize::from(region.side);
    let step = region.spacing_mm as f32 / 1000.;
    for z in 0..side - 1 {
        for x in 0..side - 1 {
            let i = z * side + x;
            let corners = [i, i + side, i + side + 1, i + 1];
            // V2 has a single water level. Extend to dry vertices so terrain
            // depth clips the surface precisely along the sloping bank.
            let Some(level) = corners.iter().find_map(|&k| region.water_mm[k]) else {
                continue;
            };
            let [a, b, c, d] = corners.map(|k| {
                Vec3::new(
                    (k % side) as f32 * step,
                    level as f32 / 1000.,
                    (k / side) as f32 * step,
                )
            });
            let color = if corners.iter().any(|&k| region.water_mm[k].is_none()) {
                0x70e4d6
            } else {
                0x2aa9c2
            };
            brush.triangle([a, b, c], color);
            brush.triangle([a, c, d], color);
            if (x * 7 + z * 11) % 5 == 0 {
                let p = (a + c) * 0.5 + Vec3::Y * 0.012;
                brush.triangle(
                    [p - Vec3::X * 0.6, p + Vec3::Z * 0.085, p + Vec3::X * 0.6],
                    0xd9fffa,
                );
            }
        }
    }
    (!brush.positions.is_empty()).then(|| brush.finish())
}

pub fn plant(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    valley: &Valley,
    region: &Region,
) {
    if let Some(surface) = water(region) {
        commands.spawn((
            Mesh3d(meshes.add(surface)),
            MeshMaterial3d(materials.add(StandardMaterial {
                perceptual_roughness: 0.21,
                reflectance: 0.68,
                ..default()
            })),
        ));
    }
    let paint = materials.add(StandardMaterial {
        double_sided: true,
        cull_mode: None,
        perceptual_roughness: 1.,
        ..default()
    });
    let blossom = meshes.add(tree(false));
    let fir = meshes.add(tree(true));
    let grass = meshes.add(tuft([0x388354, 0x83b938, 0xbeda55]));
    let sage = meshes.add(tuft([0x297663, 0x5aa981, 0x9bce89]));
    let stone = meshes.add(Sphere::new(1.).mesh().ico(0).unwrap());
    let rock = materials.add(Color::srgb_u8(111, 119, 147));
    let mut log = Brush::default();
    log.tier(-Vec3::X, Vec3::X, 0.2, 0.17, 0x724440);
    let wood = meshes.add(log.finish());
    let mut place = |mesh: &Handle<Mesh>, at: Vec3, scale: Vec3, mat: &Handle<StandardMaterial>| {
        commands.spawn((
            Mesh3d(mesh.clone()),
            MeshMaterial3d(mat.clone()),
            Transform::from_translation(at)
                .with_rotation(Quat::from_rotation_y(at.x + at.z * 0.72))
                .with_scale(scale),
        ));
    };
    for zone in &region.scatter {
        for (i, site) in zone.foliage_sites.iter().enumerate() {
            let (mesh, scale) = match zone.biome {
                Biome::Snow => (&fir, 1.),
                Biome::Rock => (&sage, 0.45),
                Biome::Dirt => (&sage, 0.84),
                Biome::Grass if i % 5 == 0 => (&blossom, 1.1),
                Biome::Grass => (&grass, 1.),
            };
            place(
                mesh,
                site.metres().into(),
                Vec3::splat(scale * (0.85 + (i % 7) as f32 * 0.06)),
                &paint,
            );
        }
        for site in &zone.prop_sites {
            let p = Vec3::from_array(site.metres());
            if zone.prop == "fallen_log" {
                place(&wood, p + Vec3::Y * 0.15, Vec3::ONE, &paint);
            } else {
                let scale = match zone.biome {
                    Biome::Snow => Vec3::new(0.27, 1.05, 0.27),
                    Biome::Rock => Vec3::new(1., 0.74, 0.85),
                    _ => Vec3::new(0.36, 0.19, 0.28),
                };
                place(&stone, p, scale, &rock);
            }
        }
    }
    // The generator deliberately excludes the village apron from scatter.
    // Plant the verge only outside every walking lane and doorway.
    for road in &region.settlement.roads {
        let [w, d] = road.size_xz_mm.map(|n| n as f32 / 1000.);
        let (along, across) = if w > d {
            (Vec2::X, Vec2::Y)
        } else {
            (Vec2::Y, Vec2::X)
        };
        for i in 0..w.max(d) as i32 {
            for sign in [-1., 1.] {
                let offset =
                    along * (i as f32 - w.max(d) * 0.5) + across * sign * (w.min(d) * 0.5 + 0.73);
                let xz = Vec3::from_array(road.centre.metres()).xz() + offset;
                if !valley.clear(xz)
                    || region
                        .settlement
                        .roads
                        .iter()
                        .chain(&region.settlement.plaza)
                        .any(|p| {
                            let delta = (xz - Vec3::from_array(p.centre.metres()).xz()).abs();
                            delta
                                .cmple(Vec2::from_array(
                                    p.size_xz_mm.map(|mm| mm as f32 / 2000. + 0.6),
                                ))
                                .all()
                        })
                {
                    continue;
                }
                let at = valley.point(xz);
                place(&grass, at, Vec3::splat(0.79), &paint);
                if i % 12 == 2 {
                    place(&blossom, at, Vec3::splat(0.84), &paint);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn water_uses_wet_elevation_and_skips_dry_cells() {
        let mut region = elnath_worldgen::generate(crate::REGION).unwrap().region;
        region.water_mm.fill(None);
        assert!(water(&region).is_none());
        region.water_mm[0] = Some(8123);
        let mesh = water(&region).unwrap();
        assert_eq!(mesh.count_vertices(), 9);
        let positions = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .unwrap()
            .as_float3()
            .unwrap();
        assert!(
            positions
                .iter()
                .take(6)
                .all(|p| (p[1] - 8.123).abs() < 0.001)
        );
    }
}
