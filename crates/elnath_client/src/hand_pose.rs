//! Presentation only. Original angles keyed to Handcraft contact landmarks
//! (see NOTICE). Frames are retimed to the desktop gestures, never receipts.
use super::{Joint, SOCIAL_S, STEP_S, smooth, turn};
use bevy::prelude::*;
use bevy_vrm1::prelude::*;
use elnath_sim::Task;

// Source frame, wrist flexion in degrees, closure percentages in catalog
// order (index, middle, ring, little, thumb). Each take drives both hands.
struct Key(u16, i8, [u8; 5]);

const PICKUP_GRIP: &[Key] = &[
    Key(0, 0, [0; 5]),
    Key(38, -9, [8, 6, 9, 12, 4]),
    Key(64, 12, [85, 18, 24, 28, 90]),
    Key(118, 17, [85, 18, 24, 28, 90]),
    Key(148, -5, [8, 6, 9, 12, 4]),
    Key(190, 0, [0; 5]),
];
const CARRY_HOLD: &[Key] = &[
    Key(0, 0, [0; 5]),
    Key(65, 10, [75, 85, 90, 82, 84]),
    Key(131, 16, [75, 85, 90, 82, 84]),
    Key(142, 14, [75, 85, 90, 82, 40]),
    Key(158, 14, [75, 85, 90, 82, 84]),
    Key(185, 10, [75, 85, 90, 82, 84]),
    Key(217, 0, [0; 5]),
    Key(263, 0, [0; 5]),
];
const GIFT_OFFER: &[Key] = &[
    Key(0, 5, [65, 70, 68, 62, 74]),
    Key(93, -15, [65, 70, 68, 62, 74]),
    Key(112, -17, [65, 70, 68, 62, 74]),
    Key(153, -12, [5, 8, 12, 15, 6]),
    Key(212, 0, [0; 5]),
];

#[derive(Default, Debug, Clone, Copy)]
struct Pose {
    wrist: f32,
    curl: [f32; 5],
}

impl Pose {
    fn sample(keys: &[Key], phase: f32) -> Self {
        let [_, .., last] = keys else {
            return Self::default();
        };
        let frame = phase.clamp(0., 1.) * f32::from(last.0);
        let i = keys.partition_point(|k| f32::from(k.0) < frame).max(1);
        let (a, b) = (&keys[i - 1], &keys[i]);
        let t = smooth((frame - f32::from(a.0)) / f32::from(b.0 - a.0));
        let lerp = |x: f32, y: f32| x + t * (y - x);
        Self {
            wrist: lerp(a.1.into(), b.1.into()).to_radians(),
            curl: std::array::from_fn(|j| lerp(a.2[j].into(), b.2[j].into()) * 0.01),
        }
    }

    fn joint_delta(self, slot: usize, sign: f32) -> Quat {
        if slot == 0 {
            return turn(Vec3::Z, -sign * self.wrist);
        }
        let digit = (slot - 1) / 3;
        let link = (slot - 1) % 3;
        let curl = self.curl[digit];
        if digit == 4 {
            // Keep the thumb pad on the +Z side of the curled index.
            turn(Vec3::Y, sign * curl * [0.11, 0.14, 0.09][link])
                * turn(Vec3::Z, -sign * curl * [0.32, 0.26, 0.2][link])
        } else {
            turn(Vec3::Z, -sign * curl * [0.68, 0.94, 0.52][link])
        }
    }
}

const CARRY_S: f32 = 1.25;

#[derive(Default, Debug)]
pub(super) struct Layer {
    carry_s: f32,
    pose: Pose,
    weight: f32,
}

impl Layer {
    pub(super) fn carry(&mut self) {
        self.carry_s = CARRY_S;
    }

    pub(super) fn advance_grip(
        &mut self,
        work: Option<Task>,
        work_s: f32,
        social_s: f32,
        offer: bool,
    ) {
        let target = if social_s > 0. {
            self.carry_s = 0.;
            let phase = 1. - social_s / SOCIAL_S;
            // Greetings use only the open-palm withdrawal.
            Some(Pose::sample(
                GIFT_OFFER,
                if offer { phase } else { 0.72 + 0.28 * phase },
            ))
        } else if let Some(task) = work {
            self.carry_s = 0.;
            let rate = if task == Task::Gather { 1. } else { 2. };
            Some(Pose::sample(PICKUP_GRIP, (work_s * rate).fract()))
        } else if self.carry_s > 0. {
            self.carry_s = (self.carry_s - STEP_S).max(0.);
            Some(Pose::sample(CARRY_HOLD, 1. - self.carry_s / CARRY_S))
        } else {
            None
        };
        // Ease interruptions and release back to the sampled VRMA, including
        // a cancelled gather. Never feed a posed Transform back into the filter.
        if let Some(target) = target {
            self.weight = (self.weight + STEP_S / 0.1).min(1.);
            self.pose.wrist += (target.wrist - self.pose.wrist) * 0.4;
            for (value, next) in self.pose.curl.iter_mut().zip(target.curl) {
                *value += (next - *value) * 0.4;
            }
        } else {
            self.weight = (self.weight - STEP_S / 0.12).max(0.);
            if self.weight == 0. {
                self.pose = default();
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Hands(Vec<(Joint, usize, f32)>);

impl Hands {
    pub(super) fn bind(root: &EntityRef, joint: impl Fn(Entity) -> Option<Joint>) -> Self {
        let mut tracks = Vec::new();
        macro_rules! hand {
            ($sign:expr, $($role:ty),+ $(,)?) => {
                for (slot, link) in [$(root.get::<$role>().and_then(|b| joint(b.0))),+]
                    .into_iter().enumerate()
                {
                    if let Some(link) = link {
                        tracks.push((link, slot, $sign));
                    }
                }
            };
        }
        hand!(
            1.,
            LeftHandBoneEntity,
            LeftIndexProximalBoneEntity,
            LeftIndexIntermediateBoneEntity,
            LeftIndexDistalBoneEntity,
            LeftMiddleProximalBoneEntity,
            LeftMiddleIntermediateBoneEntity,
            LeftMiddleDistalBoneEntity,
            LeftRingProximalBoneEntity,
            LeftRingIntermediateBoneEntity,
            LeftRingDistalBoneEntity,
            LeftLittleProximalBoneEntity,
            LeftLittleIntermediateBoneEntity,
            LeftLittleDistalBoneEntity,
            LeftThumbMetacarpalBoneEntity,
            LeftThumbProximalBoneEntity,
            LeftThumbDistalBoneEntity,
        );
        hand!(
            -1.,
            RightHandBoneEntity,
            RightIndexProximalBoneEntity,
            RightIndexIntermediateBoneEntity,
            RightIndexDistalBoneEntity,
            RightMiddleProximalBoneEntity,
            RightMiddleIntermediateBoneEntity,
            RightMiddleDistalBoneEntity,
            RightRingProximalBoneEntity,
            RightRingIntermediateBoneEntity,
            RightRingDistalBoneEntity,
            RightLittleProximalBoneEntity,
            RightLittleIntermediateBoneEntity,
            RightLittleDistalBoneEntity,
            RightThumbMetacarpalBoneEntity,
            RightThumbProximalBoneEntity,
            RightThumbDistalBoneEntity,
        );
        Self(tracks)
    }

    pub(super) fn blend_hands(&self, layer: &Layer, mut apply: impl FnMut(Joint, Quat, f32)) {
        if layer.weight > 0. {
            for &(joint, slot, sign) in &self.0 {
                apply(joint, layer.pose.joint_delta(slot, sign), layer.weight);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The common wrist transform cancels. Use millimeters so
    // ray/triangle determinants remain well above the absolute epsilon.
    fn edge_hits(edges: &[[f32; 3]], surface: &[[f32; 3]]) -> usize {
        use bevy::math::Affine3A;
        use bevy::picking::mesh_picking::ray_cast::{Backfaces, ray_mesh_intersection};

        let mut hits = 0;
        for tri in edges.as_chunks::<3>().0 {
            for i in 0..3 {
                let origin = Vec3::from(tri[i]);
                let edge = Vec3::from(tri[(i + 1) % 3]) - origin;
                let ray = Ray3d::new(origin, Dir3::new(edge).unwrap());
                let hit = ray_mesh_intersection::<u32>(
                    ray,
                    &Affine3A::IDENTITY,
                    surface,
                    None,
                    None,
                    None,
                    Backfaces::Include,
                );
                if hit.is_some_and(|hit| hit.distance <= edge.length()) {
                    hits += 1;
                }
            }
        }
        hits
    }

    // Rigid weights and bind-space sizing match silk.wesl. Each joint
    // rotates around its bind pivot, then inherits its parent's motion.
    fn deform(
        vertices: &[(Vec3, usize)],
        binds: [Mat4; 3],
        pose: Pose,
        first_slot: usize,
        sign: f32,
        limbs: f32,
    ) -> Vec<[f32; 3]> {
        let mut parent = Mat4::IDENTITY;
        let transforms: [Mat4; 3] = std::array::from_fn(|i| {
            let rotation = Mat4::from_quat(pose.joint_delta(first_slot + i, sign));
            parent = parent * binds[i].inverse() * rotation * binds[i];
            parent
        });
        vertices
            .iter()
            .map(|&(mut p, link)| {
                p.y += (p.y - 1.26) * limbs * 0.12;
                p.z *= 1. + limbs * 0.12;
                (transforms[link].transform_point3(p) * 1000.).to_array()
            })
            .collect()
    }

    #[test]
    fn bundled_pinches_clear_both_sides_of_each_glove() {
        use bevy::gltf::gltf;
        use std::path::Path;

        for rig in ["traveler.vrm", "traveler-layered.vrm"] {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/avatars")
                .join(rig);
            let model = gltf::Gltf::open(path).unwrap();
            let data = model.blob.as_deref().unwrap();
            let skin = model.skins().next().unwrap();
            let binds: Vec<_> = skin
                .reader(|_| Some(data))
                .read_inverse_bind_matrices()
                .unwrap()
                .map(|m| Mat4::from_cols_array_2d(&m))
                .collect();
            let glove = model
                .meshes()
                .next()
                .unwrap()
                .primitives()
                .find(|p| p.material().name() == Some("ink"))
                .unwrap();
            let reader = glove.reader(|_| Some(data));
            let vertices: Vec<_> = reader
                .read_positions()
                .unwrap()
                .zip(reader.read_joints(0).unwrap().into_u16())
                .map(|(p, j)| (Vec3::from(p), usize::from(j[0])))
                .collect();
            let indices: Vec<_> = reader.read_indices().unwrap().into_u32().collect();

            for (side, sign) in [("left", 1.), ("right", -1.)] {
                let chain = |roles: [&str; 3]| {
                    roles.map(|role| {
                        let name = format!("{side}{role}");
                        skin.joints().position(|n| n.name() == Some(&name)).unwrap()
                    })
                };
                let index = chain(["IndexProximal", "IndexIntermediate", "IndexDistal"]);
                let thumb = chain(["ThumbMetacarpal", "ThumbProximal", "ThumbDistal"]);
                let triangles = |links: [usize; 3]| {
                    let mut out = Vec::new();
                    for tri in indices.as_chunks::<3>().0 {
                        if links.contains(&vertices[tri[0] as usize].1) {
                            for &id in tri {
                                let (p, joint) = vertices[id as usize];
                                out.push((p, links.iter().position(|&j| j == joint).unwrap()));
                            }
                        }
                    }
                    assert_eq!(out.len(), 96 * 3);
                    out
                };
                let index_tri = triangles(index);
                let thumb_tri = triangles(thumb);
                let pinch = Pose::sample(PICKUP_GRIP, 0.5);
                for step in 0..=10 {
                    let closure = step as f32 / 10.;
                    let pose = Pose {
                        curl: pinch.curl.map(|x| x * closure),
                        ..pinch
                    };
                    for limbs in [0., 0.5, 1.] {
                        let a = deform(&index_tri, index.map(|j| binds[j]), pose, 1, sign, limbs);
                        let b = deform(&thumb_tri, thumb.map(|j| binds[j]), pose, 13, sign, limbs);
                        assert_eq!(
                            (edge_hits(&a, &b), edge_hits(&b, &a)),
                            (0, 0),
                            "{rig} {side}, closure {closure}, limbs {limbs}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn clip_landmarks_and_mirrored_joint_limits() {
        for keys in [PICKUP_GRIP, CARRY_HOLD, GIFT_OFFER] {
            assert!(keys.len() >= 2);
            assert_eq!(keys[0].0, 0);
            assert!(keys.windows(2).all(|w| w[0].0 < w[1].0));
            for key in keys {
                assert!(key.1.abs() <= 20 && key.2.iter().all(|&v| v <= 100));
            }
            for frame in 0..=300 {
                let pose = Pose::sample(keys, frame as f32 / 300.);
                for slot in 0..16 {
                    let l = pose.joint_delta(slot, 1.);
                    let r = pose.joint_delta(slot, -1.);
                    assert!(l.is_normalized() && r.is_normalized());
                    assert!(l.angle_between(Quat::IDENTITY) < 1.);
                    assert!(r.abs_diff_eq(Quat::from_xyzw(l.x, -l.y, -l.z, l.w), 1e-6));
                }
            }
        }
        let pinch = Pose::sample(PICKUP_GRIP, 0.5);
        assert!(pinch.curl[0] > 0.8 && pinch.curl[4] > 0.8 && pinch.curl[1] < 0.2);
        let check = Pose::sample(CARRY_HOLD, 142. / 263.);
        assert!(check.curl[4] < 0.5 && check.curl[2] > 0.8);
        assert!(Pose::sample(GIFT_OFFER, 0.8).curl[4] < 0.1);
    }

    #[test]
    fn fingerless_mask_blends_wrist_only_and_releases() {
        let mut world = World::new();
        let wrist = world.spawn_empty().id();
        let elbow = world.spawn_empty().id();
        let root = world
            .spawn((LeftHandBoneEntity(wrist), LeftLowerArmBoneEntity(elbow)))
            .id();
        let hands = Hands::bind(&world.entity(root), |entity| {
            Some(Joint {
                entity,
                model: default(),
                rest: default(),
            })
        });
        let mut layer = Layer::default();
        layer.advance_grip(
            Some(Task::Craft(elnath_core::ItemKind::Pot)),
            0.25,
            0.,
            false,
        );
        let mut seen = Vec::new();
        hands.blend_hands(&layer, |j, delta, weight| {
            assert!(weight > 0. && weight < 1.);
            assert!(delta.angle_between(Quat::IDENTITY) > 0.05);
            seen.push(j.entity);
        });
        assert_eq!(seen, [wrist]);
        for _ in 0..12 {
            layer.advance_grip(None, 0., 0., false);
        }
        hands.blend_hands(&layer, |_, _, _| {
            panic!("idle must leave the VRMA untouched")
        });
    }

    #[test]
    fn social_cues_interrupt_carry_and_greetings_keep_the_palm_open() {
        for offer in [true, false] {
            let mut layer = Layer::default();
            layer.carry();
            for _ in 0..30 {
                layer.advance_grip(None, 0., 0., false);
            }
            assert!(layer.pose.curl[2] > 0.8);
            for tick in 1..=14 {
                layer.advance_grip(None, 0., SOCIAL_S - tick as f32 * STEP_S, offer);
            }
            assert_eq!(layer.carry_s, 0.);
            assert!(layer.pose.wrist < -0.05);
            assert_eq!(layer.pose.curl[0] > 0.5, offer);
        }
    }
}
