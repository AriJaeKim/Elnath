//! Original procedural stand-ins using the same MToon pass as imported VRMs.
use bevy::{prelude::*, render::render_resource::Face};
use bevy_vrm1::prelude::{MToonMaterial, MToonOutline, OutlineWidthMode, Shade};

// The current world schema identifies a resident by lot and has no display name.
pub fn name(slot: usize) -> &'static str {
    [
        "Toma", "Ren", "Aya", "Niko", "Sora", "Mio", "Lin", "Hana", "Kiri",
    ][slot % 9]
}

type Paint = Handle<MToonMaterial>;

pub struct Avatars {
    ball: Handle<Mesh>,
    skirt: Handle<Mesh>,
    skin: Paint,
    ink: Paint,
    gold: Paint,
    linen: Paint,
    coats: [Paint; 4],
    hair: [Paint; 4],
}

impl Avatars {
    pub fn new(meshes: &mut Assets<Mesh>, materials: &mut Assets<MToonMaterial>) -> Self {
        let mut paint = |rgb: u32| {
            let [_, r, g, b] = rgb.to_be_bytes();
            let base_color = Color::srgb_u8(r, g, b);
            let c = base_color.to_linear();
            materials.add(MToonMaterial {
                base_color,
                shade: Shade {
                    color: LinearRgba::rgb(c.red * 0.55, c.green * 0.46, c.blue * 0.7),
                    shading_shift_factor: -0.18,
                    ..default()
                },
                outline: MToonOutline {
                    mode: OutlineWidthMode::WorldCoordinates,
                    width_factor: 0.006,
                    color: LinearRgba::rgb(0.025, 0.014, 0.056),
                    ..default()
                },
                cull_mode: Some(Face::Back),
                ..default()
            })
        };
        Self {
            ball: meshes.add(Sphere::new(1.).mesh().uv(20, 14)),
            skirt: meshes.add(ConicalFrustum {
                radius_top: 0.55,
                radius_bottom: 1.,
                height: 1.,
            }),
            skin: paint(0xffd3ad),
            ink: paint(0x272044),
            gold: paint(0xffba43),
            linen: paint(0xfff3dc),
            coats: [0x305dc3, 0xcd4058, 0x148d87, 0x9450ae].map(&mut paint),
            hair: [0xc7dbff, 0x552c4c, 0x90373d, 0x283052].map(paint),
        }
    }

    pub fn dress(&self, commands: &mut Commands, root: Entity, slot: Option<usize>) {
        let style = slot.map_or(0, |i| 1 + i % 3);
        let hair = &self.hair[style];
        let coat = &self.coats[style];
        let scarf = if slot.is_none() {
            &self.coats[1]
        } else {
            &self.gold
        };
        // Local +Z faces forward, origin at the feet. All visuals belong to the actor.
        let mut part = |mesh: &Handle<Mesh>, mat: &Paint, pos, scale, roll| {
            commands.spawn((
                ChildOf(root),
                Mesh3d(mesh.clone()),
                MeshMaterial3d(mat.clone()),
                Transform::from_translation(pos)
                    .with_scale(scale)
                    .with_rotation(Quat::from_rotation_z(roll)),
            ));
        };
        let skirt_size = Vec3::new(0.34, 0.34, 0.28);
        part(&self.skirt, coat, Vec3::Y * 0.77, skirt_size, 0.);
        part(
            &self.skirt,
            &self.gold,
            Vec3::Y * 0.6,
            Vec3::new(0.34, 0.03, 0.28),
            0.,
        );
        let mut oval = |mat: &Paint, pos: [f32; 3], size: [f32; 3], roll| {
            part(&self.ball, mat, pos.into(), size.into(), roll);
        };
        oval(&self.linen, [0., 1.03, 0.], [0.225, 0.28, 0.16], 0.);
        oval(&self.ink, [0., 0.92, 0.], [0.223, 0.07, 0.175], 0.);
        oval(&self.gold, [0., 0.92, 0.17], [0.05, 0.05, 0.02], 0.);
        oval(&self.skin, [0., 1.53, 0.04], [0.33, 0.32, 0.308], 0.);
        oval(hair, [0., 1.61, -0.066], [0.366, 0.36, 0.347], 0.);
        oval(scarf, [0., 1.24, 0.], [0.28, 0.11, 0.23], 0.);
        oval(scarf, [-0.16, 1., -0.215], [0.08, 0.34, 0.04], -0.37);
        oval(&self.ink, [0., 1.398, 0.319], [0.036, 0.009, 0.008], 0.);
        for side in [-1.0_f32, 1.] {
            let x = |v| side * v;
            oval(&self.ink, [x(0.118), 0.39, 0.], [0.085, 0.32, 0.084], 0.);
            oval(
                &self.ink,
                [x(0.118), 0.106, 0.04],
                [0.105, 0.105, 0.155],
                0.,
            );
            oval(&self.gold, [x(0.118), 0.23, 0.], [0.094, 0.035, 0.09], 0.);
            oval(coat, [x(0.274), 1.013, 0.], [0.093, 0.248, 0.109], x(0.3));
            oval(&self.skin, [x(0.351), 0.76, 0.], [0.061, 0.085, 0.069], 0.);
            oval(
                &self.ink,
                [x(0.123), 1.512, 0.319],
                [0.048, 0.076, 0.025],
                0.,
            );
            oval(
                &self.linen,
                [x(0.111), 1.541, 0.342],
                [0.015, 0.02, 0.01],
                0.,
            );
            oval(hair, [x(0.301), 1.53, 0.11], [0.081, 0.26, 0.11], x(0.12));
            oval(
                hair,
                [x(0.159), 1.762, 0.227],
                [0.117, 0.205, 0.083],
                x(0.67),
            );
            if style == 0 || style == 2 {
                oval(
                    hair,
                    [x(0.377), 1.286, -0.222],
                    [0.11, 0.391, 0.125],
                    x(0.17),
                );
                oval(scarf, [x(0.334), 1.607, -0.2], [0.108, 0.085, 0.106], 0.);
                oval(
                    &self.gold,
                    [x(0.375), 1.608, -0.12],
                    [0.049, 0.049, 0.049],
                    0.,
                );
            }
        }
        oval(hair, [-0.02, 1.751, 0.267], [0.076, 0.18, 0.088], -0.29);
    }
}
