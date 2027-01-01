//! A whole sip on the bones of both bundled avatars, through the real pose
//! systems and `tea::serve`. Only the meshes are missing.
use super::{
    Joint, Skeleton,
    hand_pose::{Hands, spawn_hands},
    test_rig,
};
use crate::{
    Player,
    avatar::PlayerRig,
    live::tests::{client, press},
    tea::{CUP_HANDLE_M, SEAT_M, TeaBreak, shown},
};
use bevy::{prelude::*, time::TimeUpdateStrategy};
use std::time::Duration;

const CYCLE_TICKS: usize = 336;
const SETTLED_TICK: usize = 42;
const RAISE_TICK: usize = 54;
const CLINK_TICK: usize = 276;

/// Bind positions in model metres, read from the VRM files. Every bone in both
/// has an identity bind rotation. The right hand is listed, in the order of the
/// hand slots: index, middle, ring, little, thumb, from the knuckle out.
struct Body {
    name: &'static str,
    head: [f32; 3],
    arm: [[f32; 3]; 3],
    digits: [[[f32; 3]; 3]; 5],
    /// From each last joint to the centre of its fingertip.
    tips_mm: [[f32; 3]; 5],
    /// Flesh around each link.
    radii_mm: [[f32; 3]; 5],
}

const TRAVELER: Body = Body {
    name: "traveler",
    head: [0., 1.41, 0.],
    arm: [[-0.165, 1.26, 0.], [-0.426, 1.26, 0.], [-0.658, 1.26, 0.]],
    digits: [
        [
            [-0.712, 1.26, 0.0225],
            [-0.72685, 1.26, 0.02415],
            [-0.739, 1.26, 0.0255],
        ],
        [
            [-0.712, 1.26, 0.0075],
            [-0.73015, 1.26, 0.00915],
            [-0.745, 1.26, 0.0105],
        ],
        [
            [-0.712, 1.26, -0.0075],
            [-0.73345, 1.26, -0.00585],
            [-0.751, 1.26, -0.0045],
        ],
        [
            [-0.712, 1.26, -0.0225],
            [-0.73015, 1.26, -0.02085],
            [-0.745, 1.26, -0.0195],
        ],
        [
            [-0.67, 1.26, 0.023],
            [-0.696, 1.26, 0.041],
            [-0.7125, 1.26, 0.04265],
        ],
    ],
    tips_mm: [
        [-2., 0., 0.],
        [-4., 0., 0.],
        [-6., 0., 0.],
        [-4., 0., 0.],
        [-7., 0., 0.],
    ],
    radii_mm: [
        [9., 8.5, 8.],
        [9., 8.5, 8.],
        [9., 8.5, 8.],
        [9., 8.5, 8.],
        [11., 11., 7.],
    ],
};

const YURA: Body = Body {
    name: "Yura",
    head: [0., 1.41836, -0.00588],
    arm: [
        [-0.11539, 1.30085, -0.02919],
        [-0.33525, 1.30085, -0.02919],
        [-0.55416, 1.30185, -0.02929],
    ],
    digits: [
        [
            [-0.63355, 1.30411, -0.00529],
            [-0.66974, 1.30363, -0.002],
            [-0.6928, 1.30303, -0.00083],
        ],
        [
            [-0.63556, 1.30384, -0.02248],
            [-0.67577, 1.30505, -0.02141],
            [-0.70184, 1.30224, -0.02098],
        ],
        [
            [-0.63255, 1.30066, -0.03877],
            [-0.67075, 1.3024, -0.04124],
            [-0.69481, 1.29854, -0.04416],
        ],
        [
            [-0.62652, 1.29774, -0.05307],
            [-0.65769, 1.29611, -0.05663],
            [-0.67472, 1.29332, -0.0591],
        ],
        [
            [-0.57732, 1.2976, -0.00848],
            [-0.61286, 1.2898, 0.0121],
            [-0.62921, 1.28505, 0.0201],
        ],
    ],
    tips_mm: [
        [-9., -5., -4.],
        [-8., -4., -7.],
        [-5., -14., -2.],
        [1., -22., -4.],
        [-18., -9., 5.],
    ],
    radii_mm: [
        [8.5, 6.5, 5.],
        [8.5, 6.5, 5.],
        [8.5, 6.5, 5.],
        [7., 5.5, 5.],
        [11., 8., 6.],
    ],
};

/// Half the thickness of the palm between the wrist and the knuckles.
const PALM_M: f32 = 0.013;

struct Scene {
    app: App,
    /// The right wrist, then its digits.
    hand: [Entity; 16],
    elbow: Entity,
}

impl Scene {
    fn new(body: &Body, scale: f32) -> Self {
        let mut app = client();
        app.add_plugins(TransformPlugin);
        crate::secondary::register(&mut app);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
            1. / 60.,
        )));
        let world = app.world_mut();
        let player = world
            .query_filtered::<Entity, With<Player>>()
            .single(world)
            .unwrap();
        let [root, ..] = test_rig(world, player);
        let mut rig = world.entity_mut(root).take::<Skeleton>().unwrap();
        let mut bind = |entity: Entity, parent: Entity, at: Vec3, origin: Vec3| {
            let [model, rest] = [at, at - origin].map(Transform::from_translation);
            world.entity_mut(entity).insert((ChildOf(parent), rest));
            Joint {
                entity,
                model,
                rest,
            }
        };
        // The arms hang off the trunk, so its lean and breath reach the hands.
        let hips = rig.hips.model.translation;
        rig.hips = bind(rig.hips.entity, root, hips, Vec3::ZERO);
        let spine = rig.spine.model.translation;
        rig.spine = bind(rig.spine.entity, rig.hips.entity, spine, hips);
        rig.head = bind(rig.head.entity, rig.spine.entity, body.head.into(), spine);
        let hands = spawn_hands(world, root);
        let mut joints = vec![];
        for ((side, ids), out) in rig.sides.iter_mut().zip(hands).zip([-1., 1.]) {
            let mut bind = |entity: Entity, parent: Entity, at: Vec3, origin: Vec3| {
                let [model, rest] = [at, at - origin].map(Transform::from_translation);
                world.entity_mut(entity).insert((ChildOf(parent), rest));
                Joint {
                    entity,
                    model,
                    rest,
                }
            };
            let at = |p: [f32; 3]| Vec3::from(p) * Vec3::new(out, 1., 1.);
            let [upper, elbow, wrist] = body.arm.map(at);
            side.arm = bind(side.arm.entity, rig.spine.entity, upper, spine);
            side.elbow = bind(side.elbow.entity, side.arm.entity, elbow, upper);
            let hand = bind(ids[0], side.elbow.entity, wrist, elbow);
            side.wrist = Some(hand);
            joints.push(hand);
            for (d, digit) in body.digits.iter().enumerate() {
                let (mut parent, mut origin) = (ids[0], wrist);
                for (l, &p) in digit.iter().enumerate() {
                    let id = ids[1 + d * 3 + l];
                    joints.push(bind(id, parent, at(p), origin));
                    (parent, origin) = (id, at(p));
                }
            }
        }
        rig.hands = Hands::bind(&world.entity(root), |e| {
            joints.iter().copied().find(|j| j.entity == e)
        });
        let elbow = rig.sides[1].elbow.entity;
        world
            .entity_mut(root)
            .insert((PlayerRig, rig, Transform::from_scale(Vec3::splat(scale))));
        app.update();
        Self {
            app,
            hand: hands[1],
            elbow,
        }
    }

    fn at(&self, entity: Entity) -> Vec3 {
        self.app
            .world()
            .get::<GlobalTransform>(entity)
            .unwrap()
            .translation()
    }
}

/// Distance to the outside of the bowl, in the cup's own metres.
fn bowl(p: Vec3) -> f32 {
    const PROFILE: [[f32; 2]; 4] = [[0., 0.02], [0.008, 0.022], [0.028, 0.036], [0.056, 0.043]];
    let y = p.y.clamp(0., 0.056);
    let i = (1..3).find(|&i| y <= PROFILE[i][0]).unwrap_or(3);
    let [[a, from], [b, to]] = [PROFILE[i - 1], PROFILE[i]];
    let out = p.xz().length() - from.lerp(to, (y - a) / (b - a));
    // The wall leans out by 45 degrees at most.
    let wall = out * if out > 0. { 0.7 } else { 1. };
    if p.y == y {
        wall
    } else {
        wall.max(0.).hypot(p.y - y)
    }
}

/// Height over the saucer under the cup, in the cup's own metres.
fn saucer(p: Vec3) -> f32 {
    let r = p.xz().length();
    if r < 0.068 {
        p.y - 0.005 * ((r - 0.034) / 0.033).clamp(0., 1.)
    } else {
        (r - 0.068).hypot(p.y - 0.003)
    }
}

#[test]
fn the_hand_follows_the_cup_by_its_handle_through_whole_sips() {
    for body in [TRAVELER, YURA] {
        for scale in [0.6, 1., 1.4] {
            let mut scene = Scene::new(&body, scale);
            press(&mut scene.app, KeyCode::KeyT);
            scene.app.update();
            scene
                .app
                .world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .clear();
            let along = (Vec3::from(body.arm[2]) - Vec3::from(body.arm[1])).normalize();
            let [mut miss, mut swing, mut roll] = [0_f32; 3];
            let [mut palm, mut fingers, mut plate] = [f32::MAX; 3];
            let mut last: Option<[Vec3; 2]> = None;
            for tick in 1..=2 * CYCLE_TICKS {
                scene.app.update();
                let tea = *scene.app.world().resource::<TeaBreak>();
                let [dish, cup] = shown(scene.app.world_mut()).unwrap();
                let case = format!("{} {scale}x tick {tick}", body.name);
                let sip = tick % CYCLE_TICKS;
                assert_eq!(tea.grip() == 1., (51..=279).contains(&sip), "{case}");
                assert!((RAISE_TICK..=CLINK_TICK).contains(&sip) || tea.lift() == 0.);
                assert!(tea.lift() == 0. || tea.grip() == 1., "{case}");
                if sip == CLINK_TICK || tea.lift() == 0. {
                    let seat = dish.translation + Vec3::Y * SEAT_M * dish.scale.y;
                    let gap = cup.translation.distance(seat);
                    assert!(gap <= 1e-4, "{case}: {gap} m");
                }
                if tick < SETTLED_TICK {
                    continue;
                }
                // The pads of the index finger and the thumb stay on the handle.
                let wrist = scene.at(scene.hand[0]);
                let pinch = (scene.at(scene.hand[3]) + scene.at(scene.hand[15])) / 2.;
                let handle = cup.transform_point(CUP_HANDLE_M);
                if tea.grip() == 1. {
                    miss = miss.max(handle.distance(pinch));
                }
                // No snap anywhere, including where the fingers open and close.
                if let Some([c, w]) = last {
                    let step = cup.translation.distance(c).max(wrist.distance(w));
                    assert!(step < 0.01 * scale, "{case}: {step} m");
                }
                last = Some([cup.translation, wrist]);

                let inverse = cup.compute_affine().inverse();
                let local = |p: Vec3| inverse.transform_point3(p);
                for d in 0..4 {
                    let knuckle = scene.at(scene.hand[1 + d * 3]);
                    for i in 0..=8 {
                        let p = local(wrist.lerp(knuckle, i as f32 / 8.));
                        palm = palm.min(bowl(p) - PALM_M);
                    }
                }
                for d in 0..5 {
                    let bones: [_; 3] = std::array::from_fn(|l| {
                        *scene
                            .app
                            .world()
                            .get::<GlobalTransform>(scene.hand[1 + d * 3 + l])
                            .unwrap()
                    });
                    let tip = Vec3::from(body.tips_mm[d]) / 1000.;
                    let ends = [
                        bones[0].translation(),
                        bones[1].translation(),
                        bones[2].translation(),
                        bones[2].transform_point(tip),
                    ];
                    for l in 0..3 {
                        let flesh = body.radii_mm[d][l] / 1000.;
                        for i in 0..=6 {
                            let p = local(ends[l].lerp(ends[l + 1], i as f32 / 6.));
                            fingers = fingers.min(bowl(p) - flesh);
                            if tea.lift() == 0. {
                                plate = plate.min(saucer(p) - flesh);
                            }
                        }
                    }
                }
                // Swing and roll of the wrist out of the forearm, and the roll
                // that the elbow takes.
                for (entity, wrist) in [(scene.hand[0], true), (scene.elbow, false)] {
                    let q = scene.app.world().get::<Transform>(entity).unwrap().rotation;
                    let turned = 2. * q.xyz().dot(along).atan2(q.w);
                    let turned = turned.sin().atan2(turned.cos()).abs();
                    if wrist {
                        roll = roll.max(turned.to_degrees());
                        swing = swing.max((q * along).angle_between(along).to_degrees());
                    }
                }
            }
            println!(
                "{} {scale}x: pinch {:.3} mm off, palm {:.1} mm, fingers {:.1} mm, saucer {:.1} mm, wrist swing {swing:.1}, roll {roll:.1}",
                body.name,
                miss * 1e3,
                palm * 1e3,
                fingers * 1e3,
                plate * 1e3,
            );
            assert!(miss <= 0.0005, "{} {scale}x: {miss} m", body.name);
            assert!(palm > 0., "{} {scale}x: palm {palm} m", body.name);
            assert!(fingers.min(plate) > -0.001, "{fingers} {plate}");
            assert!(swing < 45. && roll < 36., "{swing} {roll}");
        }
    }
}
