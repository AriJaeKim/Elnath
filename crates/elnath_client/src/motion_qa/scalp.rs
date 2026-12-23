//! Hair-to-head coverage on posed triangles. Pixels and materials play no part.
use crate::{
    secondary::render::Source,
    silk::{self, Silk},
};
use bevy::{
    ecs::system::SystemParam,
    gltf::GltfMaterialName,
    mesh::{
        VertexAttributeValues,
        skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    },
    prelude::*,
};
use serde::Serialize;

/// Head-mesh height above which skin should lie under hair or headgear.
const CRANIUM_FROM: f32 = 0.75;
/// Hair may graze the scalp by this much before it counts as exposed.
const TOLERANCE_M: f32 = 0.002;
/// Ignore scalp that is edge-on or faces away from the eye.
const MIN_FACING: f32 = 0.2;
/// Look down on the crown. The level turntable camera cannot see it.
const PITCH_DEG: f32 = 30.;
/// The bundled traveler covers every sampled vertex. Leave room for thin parts.
pub(crate) const MIN_COVERAGE: f32 = 0.98;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Role {
    Head,
    Cover,
    /// Everything else, clothing included, only contributes to framing.
    Other,
}

pub(crate) struct Vertex {
    pub rest_y: f32,
    pub position: Vec3,
    pub normal: Vec3,
    /// The head bone carries most of the weight.
    pub on_head: bool,
}

pub(crate) struct Part {
    pub role: Role,
    pub vertices: Vec<Vertex>,
    pub triangles: Vec<[u32; 3]>,
}

#[derive(Default)]
pub(crate) struct Scalp {
    cranium: Vec<(Vec3, Vec3)>,
    cover: Vec<[Vec3; 3]>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Coverage {
    pub visible_vertices: usize,
    pub exposed_vertices: usize,
    pub ratio: f32,
    pub passed: bool,
}

impl Scalp {
    /// `None` when no part is recognizable as a head. That is unknown, not bald.
    pub fn new(parts: &[Part]) -> Option<Self> {
        let mut head = Vec::new();
        let mut cover = Vec::new();
        for part in parts {
            // First-person splits can leave vertices that no triangle draws.
            let corners = part.triangles.iter().flatten();
            match part.role {
                Role::Head => {
                    let mut drawn = vec![false; part.vertices.len()];
                    for &i in corners {
                        drawn[i as usize] = true;
                    }
                    head.extend(
                        part.vertices
                            .iter()
                            .zip(drawn)
                            .filter_map(|(v, drawn)| (drawn && v.on_head).then_some(v)),
                    );
                }
                Role::Cover => cover.extend(
                    part.triangles
                        .iter()
                        .map(|t| t.map(|i| part.vertices[i as usize].position)),
                ),
                Role::Other => {}
            }
        }
        let low = head.iter().map(|v| v.rest_y).fold(f32::INFINITY, f32::min);
        let high = head
            .iter()
            .map(|v| v.rest_y)
            .fold(f32::NEG_INFINITY, f32::max);
        let cut = low + (high - low) * CRANIUM_FROM;
        let cranium: Vec<_> = head
            .iter()
            .filter(|v| v.rest_y >= cut)
            .map(|v| (v.position, v.normal))
            .collect();
        (high > low).then_some(Self { cranium, cover })
    }

    /// Orbit at the turntable distance around the head, `forward` being yaw 0.
    pub fn at_yaw(&self, forward: Quat, yaw_deg: i32) -> Option<Coverage> {
        let centre = self.cranium.iter().map(|v| v.0).sum::<Vec3>() / self.cranium.len() as f32;
        let orbit = crate::holdout::offset(yaw_deg);
        let tilt = Quat::from_axis_angle(orbit.cross(Vec3::Y).normalize(), PITCH_DEG.to_radians());
        self.seen_from(centre, centre + forward * (tilt * orbit))
    }

    fn seen_from(&self, centre: Vec3, eye: Vec3) -> Option<Coverage> {
        let view = Transform::from_translation(eye)
            .looking_at(centre, Vec3::Y)
            .compute_affine()
            .inverse();
        // Screen position on the plane one metre away, then inverse depth,
        // which interpolates linearly across a projected triangle.
        let project = |p: Vec3| {
            let v = view.transform_point3(p);
            (v.z < -0.01).then(|| (v.truncate() / -v.z, -1. / v.z))
        };
        let mut points: Vec<_> = self
            .cranium
            .iter()
            .filter(|(p, n)| n.dot((eye - *p).normalize_or_zero()) > MIN_FACING)
            .filter_map(|&(p, _)| {
                let (at, inverse) = project(p)?;
                Some((at, 1. / (1. / inverse + TOLERANCE_M), false))
            })
            .collect();
        points.sort_by(|a, b| a.0.x.total_cmp(&b.0.x));
        for corners in &self.cover {
            let [Some(a), Some(b), Some(c)] = corners.map(project) else {
                continue;
            };
            let area = (b.0 - a.0).perp_dot(c.0 - a.0);
            if area == 0. || !area.is_finite() {
                continue;
            }
            let low = a.0.min(b.0).min(c.0);
            let high = a.0.max(b.0).max(c.0);
            let start = points.partition_point(|p| p.0.x < low.x);
            for (p, farthest, covered) in &mut points[start..] {
                if p.x > high.x {
                    break;
                }
                if *covered || p.y < low.y || p.y > high.y {
                    continue;
                }
                let v = (*p - a.0).perp_dot(c.0 - a.0) / area;
                let w = (b.0 - a.0).perp_dot(*p - a.0) / area;
                let u = 1. - v - w;
                *covered = u.min(v).min(w) >= 0. && u * a.1 + v * b.1 + w * c.1 >= *farthest;
            }
        }
        let visible = points.len();
        let exposed = points.iter().filter(|p| !p.2).count();
        let ratio = 1. - exposed as f32 / visible as f32;
        (visible > 0).then_some(Coverage {
            visible_vertices: visible,
            exposed_vertices: exposed,
            ratio,
            passed: ratio >= MIN_COVERAGE,
        })
    }
}

type Skinned<'w, 's> = Query<
    'w,
    's,
    (
        &'static Mesh3d,
        &'static SkinnedMesh,
        &'static InheritedVisibility,
        Option<&'static MeshMaterial3d<Silk>>,
        Option<&'static Source>,
        Option<&'static GltfMaterialName>,
    ),
>;

/// The player's drawn meshes at the current pose.
#[derive(SystemParam)]
pub(crate) struct Meshes<'w, 's> {
    children: Query<'w, 's, &'static Children>,
    parts: Skinned<'w, 's>,
    meshes: Res<'w, Assets<Mesh>>,
    binds: Res<'w, Assets<SkinnedMeshInverseBindposes>>,
    silk: Res<'w, Assets<Silk>>,
}

impl Meshes<'_, '_> {
    pub fn pose(
        &self,
        root: Entity,
        head: Option<Entity>,
        globals: &Query<&GlobalTransform>,
    ) -> Option<Vec<Part>> {
        let mut out = Vec::new();
        for entity in self.children.iter_descendants(root) {
            let Ok((mesh, skin, visible, paint, source, name)) = self.parts.get(entity) else {
                continue;
            };
            if !visible.get() {
                continue;
            }
            let kind = source
                .map(|s| &s.silk)
                .or(paint.map(|p| &p.0))
                .and_then(|h| self.silk.get(h))
                .map(|s| s.kind);
            if kind == Some(silk::HULL) {
                continue;
            }
            let mesh = self.meshes.get(&mesh.0)?;
            let floats = |id| mesh.try_attribute(id).ok()?.as_float3();
            let positions = floats(Mesh::ATTRIBUTE_POSITION)?;
            let normals = floats(Mesh::ATTRIBUTE_NORMAL)?;
            let VertexAttributeValues::Uint16x4(ids) =
                mesh.try_attribute(Mesh::ATTRIBUTE_JOINT_INDEX).ok()?
            else {
                return None;
            };
            let VertexAttributeValues::Float32x4(weights) =
                mesh.try_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT).ok()?
            else {
                return None;
            };
            let binds = self.binds.get(&skin.inverse_bindposes)?;
            let joints = skin
                .joints
                .iter()
                .zip(binds.iter())
                .map(|(&e, bind)| Some(globals.get(e).ok()?.to_matrix() * *bind))
                .collect::<Option<Vec<_>>>()?;
            let mut vertices = Vec::with_capacity(positions.len());
            for (i, (&p, &n)) in positions.iter().zip(normals).enumerate() {
                let mut blend = Mat4::ZERO;
                let mut on_head = 0.;
                for (&id, &w) in ids.get(i)?.iter().zip(weights.get(i)?) {
                    if w != 0. {
                        blend += *joints.get(id as usize)? * w;
                        on_head += w * f32::from(skin.joints.get(id as usize).copied() == head);
                    }
                }
                vertices.push(Vertex {
                    rest_y: p[1],
                    position: blend.transform_point3(p.into()),
                    normal: blend.transform_vector3(n.into()).normalize_or_zero(),
                    on_head: on_head > 0.5,
                });
            }
            let mut indices = mesh.try_indices().ok()?.iter().map(|i| i as u32);
            let mut triangles = Vec::new();
            while let (Some(a), Some(b), Some(c)) = (indices.next(), indices.next(), indices.next())
            {
                triangles.push([a, b, c]);
            }
            if triangles
                .iter()
                .flatten()
                .any(|&i| i as usize >= vertices.len())
            {
                return None;
            }
            out.push(Part {
                role: silk::scalp_role(name.map_or("", |n| n.0.as_str()), kind),
                vertices,
                triangles,
            });
        }
        (!out.is_empty()).then_some(out)
    }
}
