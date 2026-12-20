//! Pose-only muscle targets in the nine existing mask channels.
use super::clock::Anchor;
use bevy::prelude::*;
use bevy_vrm1::prelude::*;

// Bind-relative axes. The order is shared with contact and cloth.
pub(super) const THIGH: usize = 0;
pub(super) const SHIN: usize = 1;
pub(super) const FOOT: usize = 2;
pub(super) const ARM: usize = 3;
pub(super) const ELBOW: usize = 4;
pub(super) const HAND: usize = 5;
pub(super) const SIDE: usize = 6;

// Neutral is standing straight, feet aligned, elbows extended and arms
// hanging down. In the VRM T-pose both shoulders are already raised 90°.
const ARM_DOWN_ROLL_RAD: f32 = std::f32::consts::FRAC_PI_2;

pub(super) struct Rig([(Entity, Quat); 12]);

impl Rig {
    pub fn bind(world: &World, owner: Entity) -> Option<Self> {
        let root = world.get::<RestWorldTransform>(owner)?.0;
        let mut joints = Vec::new();
        macro_rules! joint {
            ($($kind:ty),*) => {$(
                let id=world.get::<$kind>(owner)?.0;
                let rest=world.get::<RestGlobalTransform>(id)?.0.reparented_to(&root);
                if !rest.rotation.is_normalized(){return None;}
                joints.push((id,rest.rotation.inverse()));
            )*}
        }
        joint!(
            LeftUpperLegBoneEntity,
            LeftLowerLegBoneEntity,
            LeftFootBoneEntity,
            LeftUpperArmBoneEntity,
            LeftLowerArmBoneEntity,
            LeftHandBoneEntity,
            RightUpperLegBoneEntity,
            RightLowerLegBoneEntity,
            RightFootBoneEntity,
            RightUpperArmBoneEntity,
            RightLowerArmBoneEntity,
            RightHandBoneEntity
        );
        Some(Self(joints.try_into().ok()?))
    }

    pub fn sample(
        &self,
        globals: &Query<&GlobalTransform>,
        poses: &mut Vec<Transform>,
    ) -> Option<()> {
        for &(id, inv) in &self.0 {
            let mut p = super::clock::basis(*globals.get(id).ok()?)?;
            p.rotation = (p.rotation * inv).normalize();
            poses.push(p);
        }
        Some(())
    }
}

// Five normalized Gaussian basis functions, including a zero response at rest.
fn basis(x: f32) -> f32 {
    let mut total = 0.;
    let mut weighted = 0.;
    for (i, value) in [0., 0.12, 0.5, 0.88, 1.].into_iter().enumerate() {
        let d = x.clamp(0., 1.) * 4. - i as f32;
        let w = (-2. * d * d).exp();
        total += w;
        weighted += w * value;
    }
    weighted / total
}

fn rbf(x: f32) -> f32 {
    let rest = basis(0.);
    ((basis(x) - rest) / (basis(1.) - rest)).clamp(0., 1.)
}

pub(super) fn targets(anchors: &[Anchor], load: [f32; 2]) -> [Vec3; 9] {
    let mut out = [Vec3::ZERO; 9];
    for side in 0..2 {
        let q = |i: usize| anchors[9 + side * SIDE + i].pose.rotation;
        let swing = |parent: Quat, child: Quat| {
            let q = parent.inverse() * child;
            (if q.w < 0. { -q } else { q }).to_scaled_axis()
        };
        let hip = rbf(-swing(anchors[2].pose.rotation, q(THIGH)).x / 1.8);
        let knee = rbf(swing(q(THIGH), q(SHIN)).x / 2.2);
        let ankle = rbf(swing(q(SHIN), q(FOOT)).x / 0.8);
        let sign = if side == 0 { 1. } else { -1. };
        let arm = swing(anchors[0].pose.rotation, q(ARM));
        let lift = rbf(1. - (-sign * arm.z / ARM_DOWN_ROLL_RAD).clamp(0., 1.));
        let forearm = swing(q(ARM), q(ELBOW));
        let curl = rbf((-sign * forearm.y + 0.25 * forearm.x.abs()) / 2.);
        let tension = load[side] * (0.7 * knee + 0.3 * ankle);
        // Authored millimetre deltas. Only the mapped tissue next to each
        // insertion moves. No arm/calf mask is inferred from vertex names.
        out[side] = Vec3::new(sign * lift, 1.6 * lift, 1.4 * curl);
        out[2 + side] = Vec3::new(0., 2.8 * hip, -1.8 * hip);
        out[4 + side] = Vec3::new(sign * hip, 1.5 * knee, tension);
        out[6 + side] = Vec3::new(sign * 1.9 * tension, hip, 2. * knee);
        out[8].z -= hip;
    }
    for (d, a) in out.iter_mut().zip(anchors) {
        *d = a.pose.rotation * d.clamp_length_max(4.) * (0.001 * a.pose.scale.y);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bilateral_rest_and_return_from_flex_clear_all_channels() {
        let mut a: Vec<Anchor> = (0..21).map(|_| Anchor::default()).collect();
        for flex in [false, true, false] {
            for (side, sign) in [1., -1.].into_iter().enumerate() {
                let limb = &mut a[9 + side * SIDE..][..SIDE];
                let (thigh, shin, foot, arm, curl) = if flex {
                    (-1.2, 0.6, 1., -0.35, -1.3)
                } else {
                    (0., 0., 0., -90_f32.to_radians(), 0.)
                };
                limb[THIGH].pose.rotation = Quat::from_rotation_x(thigh);
                limb[SHIN].pose.rotation = Quat::from_rotation_x(shin);
                limb[FOOT].pose.rotation = Quat::from_rotation_x(foot);
                limb[ARM].pose.rotation = Quat::from_rotation_z(sign * arm);
                limb[ELBOW].pose.rotation =
                    limb[ARM].pose.rotation * Quat::from_rotation_y(sign * curl);
                limb[HAND].pose.rotation = limb[ELBOW].pose.rotation;
            }
            for (i, d) in targets(&a, [1., 1.]).into_iter().enumerate() {
                if flex {
                    assert!(d.length() > 0.0001, "inactive channel {i}");
                } else {
                    assert!(d.length() < 1e-7, "residual in channel {i}: {d:?}");
                }
            }
        }
    }

    #[test]
    fn elbow_and_stance_support_do_not_depend_on_quaternion_sign() {
        let mut a: Vec<Anchor> = (0..21).map(|_| Anchor::default()).collect();
        a[9 + ELBOW].pose.rotation = Quat::from_rotation_y(-1.3);
        a[9 + SHIN].pose.rotation = Quat::from_rotation_x(1.8);
        let loaded = targets(&a, [1., 1.]);
        let air = targets(&a, [0., 0.]);
        assert!(loaded[0].z > 0.0005 && loaded[1].z == 0.);
        assert!(loaded[6].x > air[6].x);
        a[9 + ELBOW].pose.rotation = -a[9 + ELBOW].pose.rotation;
        assert_eq!(loaded, targets(&a, [1., 1.]));
    }

    #[test]
    fn right_pose_mirrors_every_left_corrective() {
        let mut a: Vec<Anchor> = (0..21).map(|_| Anchor::default()).collect();
        for (i, pitch, yaw, roll) in [
            (THIGH, -1.2, 0.1, 0.2),
            (SHIN, 0.6, -0.1, 0.2),
            (FOOT, 0.9, 0.1, -0.2),
            (ARM, 0.2, -0.4, -0.3),
            (ELBOW, 0.3, -1.2, -0.4),
        ] {
            a[9 + i].pose.rotation = Quat::from_euler(EulerRot::XYZ, pitch, yaw, roll);
        }
        let left = targets(&a, [0.85, 0.25]);
        for i in 0..SIDE {
            let q = a[9 + i].pose.rotation;
            a[9 + SIDE + i].pose.rotation = Quat::from_xyzw(q.x, -q.y, -q.z, q.w);
            a[9 + i].pose.rotation = Quat::IDENTITY;
        }
        let right = targets(&a, [0.25, 0.85]);
        for i in [0, 2, 4, 6] {
            assert!(left[i].length() > 0.0001);
            assert_eq!(right[i + 1], left[i] * Vec3::new(-1., 1., 1.));
        }
        assert_eq!(left[8], right[8]);
    }

    #[test]
    fn unilateral_flex_is_bounded_continuous_and_root_invariant() {
        let mut a: Vec<Anchor> = (0..21).map(|_| Anchor::default()).collect();
        let mut prev = 0.;
        for i in 0..=100 {
            a[9].pose.rotation = Quat::from_rotation_x(-1.8 * i as f32 / 100.);
            let d = targets(&a, [1., 1.]);
            assert!(d[2].y >= prev && d[2].y - prev < 0.0001 && d[3] == Vec3::ZERO);
            prev = d[2].y;
        }
        assert!(prev > 0.0027);
        let before = targets(&a, [1., 1.]);
        let turn = Quat::from_rotation_y(1.4);
        for joint in &mut a {
            joint.pose.rotation = turn * joint.pose.rotation;
        }
        for (x, y) in before.into_iter().zip(targets(&a, [1., 1.])) {
            assert!((turn * x).abs_diff_eq(y, 1e-6) && y.length() <= 0.004);
        }
    }
}
