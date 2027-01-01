//! The Clay half of a Beauty and Clay pair: one flat grey for the whole
//! traveler, and the geometry each capture should draw.
//!
//! Coverage, IDs and depth come from the posed triangles on the CPU, not from a
//! GPU readback. They see a change in pose, camera, mesh or visibility between
//! the two captures. They do not see what only a shader does, such as alpha
//! cutouts and soft tissue, or meshes without a skin.
use super::parity::Geometry;
use crate::{
    Chase, Player,
    avatar::PlayerRig,
    motion_qa::scalp::{Meshes, Part},
    silk::{InkHull, Silk},
};
use bevy::{
    camera::{CameraUpdateSystems, visibility::VisibilitySystems},
    core_pipeline::tonemapping::{DebandDither, Tonemapping},
    ecs::system::SystemParam,
    light::VolumetricFog,
    mesh::skinning::SkinnedMesh,
    prelude::*,
    render::view::{ColorGrading, screenshot::Screenshot},
};
use bevy_vrm1::prelude::MToonMaterial;

const GREY: Color = Color::srgb(0.6, 0.6, 0.6);
/// Triangles that reach nearer than this are left out instead of clipped. The
/// avatar is never this near in a QA view.
const NEAR_M: f64 = 0.05;

/// A mesh that already wears the clay.
#[derive(Component)]
pub(crate) struct Clay;

type Bare = (With<SkinnedMesh>, Without<InkHull>, Without<Clay>);
/// Left out of [`Posed`], so they stay out of the picture too. Without a skin,
/// the traveler has its foot shadows.
type Unposed = Or<(With<InkHull>, (With<Mesh3d>, Without<SkinnedMesh>))>;

/// Puts every skinned mesh of the traveler in one unlit grey, hides the rest and
/// takes color grading off the camera, for the rest of the run. Whatever keeps its own material shows a
/// tint, which fails parity.
pub(crate) fn dress(
    mut commands: Commands,
    (player, camera): (Single<Entity, With<Player>>, Single<Entity, With<Chase>>),
    children: Query<&Children>,
    bare: Query<(), Bare>,
    unposed: Query<(), Unposed>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut grey: Local<Option<Handle<StandardMaterial>>>,
) {
    let grey = grey.get_or_insert_with(|| {
        materials.add(StandardMaterial {
            base_color: GREY,
            unlit: true,
            fog_enabled: false,
            double_sided: true,
            cull_mode: None,
            ..default()
        })
    });
    // Dither adds a different amount to each channel.
    commands.entity(*camera).remove::<VolumetricFog>().insert((
        Tonemapping::None,
        DebandDither::Disabled,
        ColorGrading::default(),
    ));
    for id in children.iter_descendants(*player) {
        if unposed.contains(id) {
            commands.entity(id).insert(Visibility::Hidden);
        } else if bare.contains(id) {
            let mut part = commands.entity(id);
            crate::secondary::render::undress(&mut part);
            part.remove::<(MeshMaterial3d<Silk>, MeshMaterial3d<MToonMaterial>)>()
                .insert((MeshMaterial3d(grey.clone()), Clay));
        }
    }
}

/// Adds a system that reads [`Posed`] on the very frame a screenshot is taken of.
pub(crate) fn on_shots<M>(app: &mut App, system: impl IntoSystem<(), (), M> + 'static) {
    app.add_systems(
        PostUpdate,
        IntoSystem::into_system(system)
            .after(TransformSystems::Propagate)
            .after(VisibilitySystems::VisibilityPropagate)
            .after(CameraUpdateSystems)
            .run_if(|shots: Query<(), Added<Screenshot>>| !shots.is_empty()),
    );
}

/// The traveler as the camera sees it. Read this after transforms, visibility
/// and the camera have been updated.
#[derive(SystemParam)]
pub(crate) struct Posed<'w, 's> {
    meshes: Meshes<'w, 's>,
    rig: Query<'w, 's, Entity, With<PlayerRig>>,
    globals: Query<'w, 's, &'static GlobalTransform>,
    camera: Query<'w, 's, (&'static Camera, &'static GlobalTransform), With<Chase>>,
}

impl Posed<'_, '_> {
    pub fn geometry(&self) -> Option<Geometry> {
        let (camera, eye) = self.camera.single().ok()?;
        let parts = self
            .meshes
            .pose(self.rig.single().ok()?, None, &self.globals)?;
        Some(raster(
            &parts,
            eye.to_matrix().inverse(),
            camera.clip_from_view(),
            camera.physical_target_size()?.into(),
        ))
    }
}

/// The nearest triangle at each pixel centre, from either side. IDs are the
/// parts' places in `parts`, from 1.
pub(crate) fn raster(
    parts: &[Part],
    view_from_world: Mat4,
    clip_from_view: Mat4,
    size: (u32, u32),
) -> Geometry {
    let pixels = size.0 as usize * size.1 as usize;
    let mut out = Geometry {
        size,
        coverage: vec![false; pixels],
        ids: vec![0; pixels],
        depth_m: vec![f32::INFINITY; pixels],
    };
    let (w, h) = (f64::from(size.0), f64::from(size.1));
    for (id, part) in (1..).zip(parts) {
        // Pixel position, and one over the view depth, which is linear on screen.
        let seen: Vec<Option<[f64; 3]>> = part
            .vertices
            .iter()
            .map(|vertex| {
                let view = view_from_world.transform_point3(vertex.position);
                let clip = (clip_from_view * view.extend(1.)).as_dvec4();
                let depth = -f64::from(view.z);
                (depth >= NEAR_M && clip.is_finite()).then_some([
                    (clip.x / clip.w + 1.) * 0.5 * w,
                    (1. - clip.y / clip.w) * 0.5 * h,
                    1. / depth,
                ])
            })
            .collect();
        for triangle in &part.triangles {
            let [Some(a), Some(b), Some(c)] = triangle.map(|i| seen[i as usize]) else {
                continue;
            };
            let edge = |p: [f64; 3], q: [f64; 3], x: f64, y: f64| {
                (q[0] - p[0]) * (y - p[1]) - (q[1] - p[1]) * (x - p[0])
            };
            let area = edge(a, b, c[0], c[1]);
            if area == 0. {
                continue;
            }
            // First and last pixel centres inside the bounds.
            let span = |axis: usize, limit: f64| {
                let low = a[axis].min(b[axis]).min(c[axis]);
                let high = a[axis].max(b[axis]).max(c[axis]);
                let first = (low - 0.5).ceil().clamp(0., limit) as usize;
                let end = ((high - 0.5).floor() + 1.).clamp(0., limit) as usize;
                first..end
            };
            let columns = span(0, w);
            for row in span(1, h) {
                let y = row as f64 + 0.5;
                for column in columns.clone() {
                    let x = column as f64 + 0.5;
                    let share = [edge(b, c, x, y), edge(c, a, x, y), edge(a, b, x, y)]
                        .map(|part| part / area);
                    if share.iter().any(|&s| s < 0.) {
                        continue;
                    }
                    let inverse = share[0] * a[2] + share[1] * b[2] + share[2] * c[2];
                    let depth = (1. / inverse) as f32;
                    let pixel = row * size.0 as usize + column;
                    if depth < out.depth_m[pixel] {
                        out.coverage[pixel] = true;
                        out.ids[pixel] = id;
                        out.depth_m[pixel] = depth;
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::motion_qa::scalp::Vertex;
    use crate::render_qa::parity;
    use image::RgbImage;

    pub const SIZE: (u32, u32) = (64, 48);

    fn quad(x: f32, z: f32) -> Part {
        let corners = [[-0.3, -0.3], [0.3, -0.3], [0.3, 0.3], [-0.3, 0.3]];
        Part {
            role: crate::motion_qa::scalp::Role::Other,
            vertices: corners
                .map(|[u, v]| {
                    let at = Vec3::new(x + u, v, z);
                    Vertex {
                        rest: at,
                        position: at,
                        normal: Vec3::Z,
                        on_head: false,
                    }
                })
                .into(),
            triangles: vec![[0, 1, 2], [0, 2, 3]],
        }
    }

    /// Two overlapping panels, the second 20 mm in front of the first.
    pub fn parts() -> Vec<Part> {
        vec![quad(-0.1, 0.), quad(0.2, 0.02)]
    }

    pub fn shoot(parts: &[Part]) -> Geometry {
        let eye = Transform::from_xyz(0., 0., 2.35).looking_at(Vec3::ZERO, Vec3::Y);
        let clip = bevy::math::proj::perspective_infinite_reverse(0.96, 64. / 48., 0.1);
        raster(parts, eye.to_matrix().inverse(), clip, SIZE)
    }

    pub fn grey(size: (u32, u32)) -> RgbImage {
        RgbImage::from_pixel(size.0, size.1, image::Rgb([153; 3]))
    }

    #[test]
    fn raster_keeps_the_nearest_part_at_its_linear_depth() {
        let seen = shoot(&parts());
        let at = |x: usize, y: usize| {
            let pixel = y * SIZE.0 as usize + x;
            (seen.coverage[pixel], seen.ids[pixel], seen.depth_m[pixel])
        };
        let near = |(covered, id, depth): (bool, u32, f32), want: (u32, f32)| {
            assert!(covered && id == want.0, "{id}");
            assert!((depth - want.1).abs() < 1e-5, "{depth}");
        };
        // Only the back panel, then the overlap, where the front one wins.
        near(at(25, 24), (1, 2.35));
        near(at(32, 24), (2, 2.33));
        assert!(!at(0, 0).0);
        // The order of the parts changes their IDs and nothing else.
        let mut swapped = parts();
        swapped.reverse();
        let swapped = shoot(&swapped);
        assert_eq!(seen.coverage, swapped.coverage);
        assert_eq!(seen.depth_m, swapped.depth_m);
        // Nothing behind the camera is drawn.
        assert!(!shoot(&[quad(0., 3.)]).coverage.contains(&true));
    }

    #[test]
    fn one_millimetre_on_one_vertex_fails_parity() {
        let beauty = shoot(&parts());
        let same = parity::evaluate(&beauty, &shoot(&parts()), &grey(SIZE)).unwrap();
        assert!(same.passed(), "{same:?}");
        let mut moved = parts();
        moved[1].vertices[2].position.z += 1e-3;
        let record = parity::evaluate(&beauty, &shoot(&moved), &grey(SIZE)).unwrap();
        assert!(!record.passed());
        assert!(record.mismatches.depth > 0, "{record:?}");
        assert_eq!(record.mismatches.id, 0);
    }

    #[test]
    fn clay_replaces_every_material_and_hides_ink_and_foot_shadows() {
        let mut app = App::new();
        app.init_resource::<Assets<StandardMaterial>>()
            .add_systems(Update, dress);
        let world = app.world_mut();
        let camera = world
            .spawn((
                Chase {
                    yaw: 0.,
                    distance: 4.,
                },
                Tonemapping::AgX,
                VolumetricFog::default(),
            ))
            .id();
        let player = world.spawn(Player).id();
        let own = MeshMaterial3d::<StandardMaterial>(default());
        let mesh = (Mesh3d::default(), SkinnedMesh::default());
        let silk = world
            .spawn((
                mesh.clone(),
                MeshMaterial3d::<Silk>(default()),
                ChildOf(player),
            ))
            .id();
        // Deeper, as the rig's meshes are.
        let toon = world
            .spawn((
                mesh.clone(),
                MeshMaterial3d::<MToonMaterial>(default()),
                ChildOf(silk),
            ))
            .id();
        let prop = world.spawn((mesh.clone(), own.clone(), ChildOf(toon))).id();
        let hull = world
            .spawn((
                mesh.clone(),
                InkHull,
                MeshMaterial3d::<Silk>(default()),
                ChildOf(player),
            ))
            .id();
        let shadow = world
            .spawn((Mesh3d::default(), own.clone(), ChildOf(player)))
            .id();
        let other = world.spawn((mesh, own.clone())).id();
        app.update();
        app.update();
        let world = app.world();
        let worn = |id| world.get::<MeshMaterial3d<StandardMaterial>>(id).unwrap();
        assert_ne!(worn(silk), &own);
        for id in [silk, toon, prop] {
            assert_eq!(worn(id), worn(silk));
            assert!(!world.entity(id).contains::<MeshMaterial3d<Silk>>());
            assert!(!world.entity(id).contains::<MeshMaterial3d<MToonMaterial>>());
        }
        assert_eq!(world.resource::<Assets<StandardMaterial>>().len(), 1);
        for id in [hull, shadow] {
            assert_eq!(world.get::<Visibility>(id), Some(&Visibility::Hidden));
        }
        assert_eq!(worn(shadow), &own);
        assert_eq!(worn(other), &own, "only the traveler is dressed");
        let camera = world.entity(camera);
        assert_eq!(camera.get::<Tonemapping>(), Some(&Tonemapping::None));
        assert!(!camera.contains::<VolumetricFog>());
    }
}
