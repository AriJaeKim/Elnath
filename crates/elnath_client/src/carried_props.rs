//! Owner-only display of confirmed work. The hand layer owns all timing.
use super::{
    GripFrame, Side, Skeleton, frame_rotation,
    hand_pose::{Contact, Held},
};
use crate::{
    avatar::PlayerRig,
    facade::{Finish, IRON, Kit, TRIM, cuboid, extrude},
    garden::Brush,
    ik::{TwoBone, solve_two_bone_ik},
    paint::Paint,
    secondary::Response,
    tea::TeaBreak,
};
use bevy::{camera::visibility::VisibilitySystems, prelude::*};

const TOOL_GRIP_M: Vec2 = Vec2::new(0.082, 0.029);
const BUNDLE_GRIP_M: Vec2 = Vec2::new(0.068, 0.02);

#[derive(Component)]
struct CarriedProp(Held);

/// Written by pose and consumed after propagation, for this frame only.
#[derive(Resource, Default)]
pub(super) struct BundleSupport(pub(super) Option<Entity>);

pub(super) fn register(app: &mut App) {
    let world = app.world();
    if world.contains_resource::<crate::qa::Suite>()
        || world.contains_resource::<crate::motion_qa::Run>()
        || !world.contains_resource::<Assets<Mesh>>()
        || !world.contains_resource::<Assets<Paint>>()
    {
        return;
    }
    app.init_resource::<BundleSupport>()
        .add_systems(Startup, unpack)
        .add_systems(
            PostUpdate,
            attach
                .after(TransformSystems::Propagate)
                .before(VisibilitySystems::VisibilityPropagate),
        );
}

pub(super) fn support(
    rig: &Skeleton,
    weight: f32,
    bones: &Query<&mut Transform>,
) -> Option<(f32, [[Quat; 3]; 2])> {
    if weight <= 0. {
        return None;
    }
    // Reject the pair before writing either arm. A surviving wrist socket
    // alone is no proof its shoulder and elbow can take the solved pose.
    for side in &rig.sides {
        for joint in [side.arm, side.elbow, side.wrist?] {
            if !bones.get(joint.entity).ok()?.rotation.is_normalized()
                || !joint.rest.rotation.is_normalized()
                || !joint.model.rotation.is_normalized()
            {
                return None;
            }
        }
    }
    let centre = (rig.sides[0].arm.model.translation + rig.sides[1].arm.model.translation) * 0.5;
    Some((
        weight,
        [
            arm(&rig.sides[0], centre, 1.)?,
            arm(&rig.sides[1], centre, -1.)?,
        ],
    ))
}

/// Model-space turns relative to each joint's parent. Let the solver place
/// the elbow, then use a minimal shoulder swing so a slight bind bend cannot
/// introduce a half turn of upper-arm roll.
fn arm(side: &Side, centre: Vec3, out: f32) -> Option<[Quat; 3]> {
    let root = side.arm.model.translation;
    let mid = side.elbow.model.translation;
    let tip = side.wrist?.model.translation;
    let reach = mid.distance(root) + tip.distance(mid);
    let pose = solve_two_bone_ik(&TwoBone {
        root,
        mid,
        tip,
        target: centre + Vec3::new(out * 0.26, -0.42, 0.54) * reach,
        pole: Vec3::new(out * 0.55, -1., -0.4),
        soften: 0.95,
        min_angle_rad: 0.05,
        max_angle_rad: 2.55,
        weight: 1.,
    })?;
    let shoulder = Quat::from_rotation_arc(
        (mid - root).try_normalize()?,
        (pose.mid - root).try_normalize()?,
    );
    let fore = (pose.tip - pose.mid).try_normalize()?;
    let lower = (tip - mid).try_normalize()?;
    let swing = Quat::from_rotation_arc(shoulder * lower, fore);
    // Project both normals first. As for tea, split the axial turn equally
    // across forearm and wrist without displacing the solved endpoint.
    let across = |v: Vec3| (v - fore * fore.dot(v)).try_normalize();
    let palm = across(swing * shoulder * Vec3::NEG_Y)?;
    let up = across(Vec3::Y)?;
    let angle = fore.dot(palm.cross(up)).atan2(palm.dot(up));
    let twist = Quat::from_axis_angle(lower, angle * 0.5);
    let elbow = (shoulder.inverse() * swing * shoulder * twist).normalize();
    let turns = [shoulder, elbow, twist];
    turns.iter().all(|q| q.is_normalized()).then_some(turns)
}

// A tied sheaf with a flat underside at the two palm contacts.
fn bundle(brush: &mut Brush) {
    for (i, (y, z)) in [
        (0.016, -0.032),
        (0.016, 0.),
        (0.016, 0.032),
        (0.048, -0.016),
        (0.048, 0.016),
    ]
    .into_iter()
    .enumerate()
    {
        cuboid(
            brush,
            Transform::from_xyz(0., y, z),
            Vec3::new(0.39 + 0.013 * i as f32, 0.031, 0.031),
            [0x957042, 0xe0ba73, 0xc79c5e][i % 3],
        );
    }
    // The strap follows the narrower top row. Its brass keeper spans the crown.
    // Leave the underside flush with the palm plane, even under the bindings.
    for x in [-0.095, 0.095] {
        extrude(
            brush,
            &[
                Vec2::new(-0.055, 0.),
                Vec2::new(0.055, 0.),
                Vec2::new(0.041, 0.068),
                Vec2::new(-0.041, 0.068),
            ],
            &QUAD,
            [-0.009, 0.009],
            Transform::from_xyz(x, 0., 0.)
                .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2)),
            |n| if n.y > 0.99 { TRIM } else { 0x386456 },
        );

        // Fold the edges down over the top reeds. The lighter crown peeks
        // out on either side of the keeper, below its brass face.
        extrude(
            brush,
            &[
                Vec2::new(-0.019, 0.0635),
                Vec2::new(0.019, 0.0635),
                Vec2::new(0.014, 0.067),
                Vec2::new(-0.014, 0.067),
            ],
            &QUAD,
            [-0.032, 0.032],
            Transform::from_xyz(x, 0., 0.),
            |n| if n.y > 0.99 { 0xf2d6a1 } else { 0xab7047 },
        );
    }
}

const QUAD: [[usize; 3]; 2] = [[0, 1, 2], [0, 2, 3]];

// The butt and ferrule flare away from the grip. Local Y runs along the haft.
fn tool(brush: &mut Brush) {
    cuboid(
        brush,
        Transform::from_xyz(0., 0., 0.042),
        Vec3::new(0.026, 0.026, 0.264),
        0x824728,
    );
    for (base, neck, lo, hi) in [
        (0.019, 0.015, -0.097, -0.083),
        (0.015, 0.021, 0.122, 0.1425),
    ] {
        extrude(
            brush,
            &[
                Vec2::new(-base, lo),
                Vec2::new(base, lo),
                Vec2::new(neck, hi),
                Vec2::new(-neck, hi),
            ],
            &QUAD,
            [-0.017, 0.017],
            Transform::from_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)),
            |n| if n.y.abs() > 0.99 { 0xdac18d } else { TRIM },
        );
    }
    // A narrow peen opposite the broad, burnished striking face. Keep the
    // cheeks dark and seat both the wood and the head inside the steel collar.
    extrude(
        brush,
        &[
            Vec2::new(-0.070, -0.016),
            Vec2::new(0.070, -0.026),
            Vec2::new(0.070, 0.026),
            Vec2::new(-0.070, 0.016),
        ],
        &QUAD,
        [0.1455, 0.2025],
        Transform::IDENTITY,
        |n| if n.x > 0.99 { 0xbfc9cf } else { IRON },
    );
    cuboid(
        brush,
        Transform::from_xyz(0., 0., 0.174),
        Vec3::new(0.048, 0.055, 0.063),
        0x697587,
    );
}

fn unpack(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut paints: ResMut<Assets<Paint>>,
) {
    let paint = paints.add(Paint::PLASTER);
    for (kind, name, draw) in [
        (Held::Bundle, "bound reeds", bundle as fn(&mut Brush)),
        (Held::Tool, "smith's hammer", tool),
    ] {
        let mut kit = Kit::default();
        kit.shape(name, Finish::Plaster, draw);
        let part = kit.0.pop().expect("one shape per carried prop");
        commands.spawn((
            CarriedProp(kind),
            Mesh3d(meshes.add(part.mesh)),
            MeshMaterial3d(paint.clone()),
            Transform::default(),
            Visibility::Hidden,
        ));
    }
}

fn placement(
    rig: &Skeleton,
    root: Entity,
    contact: Contact,
    global: impl Fn(Entity) -> Option<GlobalTransform>,
) -> Option<Transform> {
    let up = global(root)?.affine().transform_vector3(Vec3::Y);
    let scale = up.length() * contact.weight;
    if !scale.is_finite() || scale <= 0. {
        return None;
    }
    let frame = match contact.held {
        Held::Tool => rig.grip_frame(1, TOOL_GRIP_M, global)?,
        Held::Bundle => {
            let [left, right] = rig.grips([BUNDLE_GRIP_M; 2], global)?;
            GripFrame {
                position: left.lerp(right, 0.5),
                rotation: frame_rotation(left - right, up)?,
            }
        }
    };
    Some(
        Transform::from_translation(frame.position)
            .with_rotation(frame.rotation)
            .with_scale(Vec3::splat(scale)),
    )
}

fn attach(
    tea: Option<Res<TeaBreak>>,
    support: Res<BundleSupport>,
    rigs: Query<(Entity, &Skeleton, &Response), With<PlayerRig>>,
    globals: Query<&GlobalTransform, Without<CarriedProp>>,
    mut props: Query<(
        &CarriedProp,
        &mut Transform,
        &mut GlobalTransform,
        &mut Visibility,
    )>,
) {
    let held = rigs.single().ok().and_then(|(root, rig, response)| {
        let gait = &response.gait;
        // Tea can claim the hands between fixed ticks, before its weight rises.
        if gait.tea || tea.as_deref().is_some_and(|t| t.weight() > 0.) {
            return None;
        }
        let contact = gait.hands.contact()?;
        if contact.held == Held::Bundle && support.0 != Some(root) {
            return None;
        }
        let pose = placement(rig, root, contact, |e| globals.get(e).ok().copied())?;
        Some((contact.held, pose))
    });
    for (prop, mut local, mut global, mut shown) in &mut props {
        let Some((_, pose)) = held.filter(|(kind, _)| *kind == prop.0) else {
            shown.set_if_neq(Visibility::Hidden);
            continue;
        };
        // These are roots. Propagation already ran for this frame.
        local.set_if_neq(pose);
        global.set_if_neq(GlobalTransform::from(pose));
        shown.set_if_neq(Visibility::Inherited);
    }
}

#[cfg(test)]
#[path = "carried_props_tests.rs"]
mod tests;
