//! A solo tea break. Presentation only: nothing here reaches the simulation,
//! the journal, a save or a server. `live::sample` reads the same keys on the
//! same frame, so cancelling never delays the action that caused it.
use crate::{
    Chase, RegionVisual, Valley,
    avatar::PlayerRig,
    expression::Performance,
    facade::{Finish, IRON, Kit, Part, TRIM, WOOD, batch, cuboid, extrude, fan, lathe, turned},
    garden::Brush,
    ik::{TwoBone, solve_two_bone_ik},
    input::PadState,
    live::{
        RegionJournal,
        input_owner::{InputOwner, resolve},
    },
    locomotion::{SAUCER_GRIP_M, Skeleton, smooth},
    paint::Paint,
    practice::Bout,
    secondary::Response,
    sound::Cue,
};
use bevy::{
    asset::RenderAssetUsages,
    camera::visibility::VisibilitySystems,
    light::{NotShadowCaster, NotShadowReceiver},
    math::Affine3A,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};
use std::f32::consts::{PI, TAU};

const KEY: KeyCode = KeyCode::KeyT;
/// Everything the traveler can do instead of drinking. Held keys count, so a
/// break cannot start during a walk or a task.
const CANCEL: [KeyCode; 15] = [
    KeyCode::KeyW,
    KeyCode::KeyA,
    KeyCode::KeyS,
    KeyCode::KeyD,
    KeyCode::Space,
    KeyCode::ShiftLeft,
    KeyCode::ShiftRight,
    KeyCode::KeyE,
    KeyCode::KeyF,
    KeyCode::KeyC,
    KeyCode::KeyG,
    KeyCode::KeyU,
    // The practice dummy: light strike, heavy strike and its guard.
    KeyCode::KeyJ,
    KeyCode::KeyN,
    KeyCode::KeyH,
];

/// Seconds for the arms to leave the idle clip.
const SETTLE_S: f32 = 0.7;
// One sip in seconds: rest, raise, drink, lower, rest.
const RAISE_AT_S: f32 = 0.9;
const RAISE_S: f32 = 1.3;
const DRINK_S: f32 = 1.2;
const LOWER_AT_S: f32 = RAISE_AT_S + RAISE_S + DRINK_S;
const LOWER_S: f32 = 1.2;
/// The cup meets its saucer, which is what `Cue::TeaSip` sounds like.
const CLINK_S: f32 = LOWER_AT_S + LOWER_S;
const CYCLE_S: f32 = 5.6;
// The fingers close on the handle before the cup leaves the saucer, and let go
// once it is back.
const CLOSE_AT_S: f32 = 0.5;
const CLOSE_S: f32 = 0.35;
const OPEN_AT_S: f32 = CLINK_S + 0.05;
const OPEN_S: f32 = 0.35;
/// A stalled frame advances this far at most, so it cannot skip a sip.
const MAX_STEP_S: f32 = 0.25;
const CALM: f32 = 0.6;

const PUFFS: u8 = 5;
const PUFF_S: f32 = 1.9;
const PUFF_RISE_M: f32 = 0.17;

/// From the settlement centre: beside the south street, under a cottage eave.
/// The opening camera looks the other way.
const TABLE_M: Vec2 = Vec2::new(2.9, 6.);
const TABLE_RADIUS_M: f32 = 0.38;
/// Centre to centre, so a fight at the dummy stays off the table.
const DUMMY_GAP_M: f32 = 2.;
const TABLE_TOP_M: f32 = 0.72;

const PORCELAIN: u32 = 0xfff6e8;
const GLAZE: u32 = 0x3f7f9c;
const TEA: u32 = 0xb5652a;
const CUP_RIM_M: f32 = 0.056;
/// The cup's foot above the saucer's.
pub(crate) const SEAT_M: f32 = 0.01;
/// The middle of the handle's outer bar, from the cup's foot.
pub(crate) const CUP_HANDLE_M: Vec3 = Vec3::new(-0.0559, 0.031, 0.);
/// The raised foot, from the wrist of a straight hand at the mouth: along the
/// hand, then out of the palm. It fixes the rim at the lips.
const SIP_FOOT_M: Vec2 = Vec2::new(0.085, 0.03);
/// An open hand waits outside the handle. Fingers that opened in place would
/// pass through it.
const STAND_OFF_M: Vec3 = Vec3::new(-0.04, 0., 0.);
/// Yaw, pitch and roll of the cup hand from the bind pose, in degrees. The
/// thumb is on top at the saucer and the palm faces the handle. At the mouth a
/// thumb that high would roll the forearm past 80 degrees, so it leans back.
/// Both put the wrist along the cup's -X, so the handle faces the hand and the
/// cup needs no yaw of its own.
const SEAT_HAND_DEG: Vec3 = Vec3::new(127., -34., -54.);
const SIP_HAND_DEG: Vec3 = Vec3::new(146., -57., -32.);

/// Two mats cut from one 304 x 150 mm case lid, less a 4 mm saw kerf.
const MAT_SIDE_M: f32 = 0.15;
const MAT_THICK_M: f32 = 0.004;
/// The lid's end grain, paler than its stained face.
const LID_END: u32 = 0xc2a67c;
/// Where each setting stands on the cloth (x, z), and its yaw.
const SETTINGS: [([f32; 2], f32); 2] = [([-0.14, 0.12], 0.4), ([0.17, 0.15], 2.6)];

#[derive(Resource, Default, Clone, Copy, Debug, PartialEq)]
pub(crate) struct TeaBreak {
    // Seconds since the start, and into the current sip. None is idle.
    clock: Option<[f32; 2]>,
}

impl TeaBreak {
    fn start(&mut self) {
        self.clock = Some([0.; 2]);
    }

    /// Advances the clock. True on the step where the cup lands.
    fn step(&mut self, dt_s: f32) -> bool {
        let Some([age, sip]) = &mut self.clock else {
            return false;
        };
        let dt = if dt_s.is_finite() {
            dt_s.clamp(0., MAX_STEP_S)
        } else {
            0.
        };
        let before = *sip;
        *age = (*age + dt).min(SETTLE_S);
        *sip += dt;
        let landed = before < CLINK_S && *sip >= CLINK_S;
        if *sip >= CYCLE_S {
            *sip -= CYCLE_S;
        }
        landed
    }

    /// How far the arms have left the clip. Zero whenever idle.
    pub(crate) fn weight(&self) -> f32 {
        self.clock.map_or(0., |[age, _]| smooth(age / SETTLE_S))
    }

    /// 0 with the cup on its saucer, 1 at the mouth.
    pub(crate) fn lift(&self) -> f32 {
        self.clock.map_or(0., |[_, sip]| {
            smooth((sip - RAISE_AT_S) / RAISE_S) * (1. - smooth((sip - LOWER_AT_S) / LOWER_S))
        })
    }

    /// How far the right fingers have closed on the handle. It is 1 for as long
    /// as the cup is off its saucer.
    pub(crate) fn grip(&self) -> f32 {
        self.clock.map_or(0., |[_, sip]| {
            smooth((sip - CLOSE_AT_S) / CLOSE_S) * (1. - smooth((sip - OPEN_AT_S) / OPEN_S))
        })
    }

    fn tilt(&self) -> f32 {
        self.clock.map_or(0., |[_, sip]| {
            let drink = ((sip - RAISE_AT_S - RAISE_S) / DRINK_S).clamp(0., 1.);
            0.5 * (PI * drink).sin().powi(2)
        })
    }
}

/// Bind positions of one arm in model space, and the head above it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Arm {
    pub shoulder: Vec3,
    pub elbow: Vec3,
    pub wrist: Vec3,
    pub head: Vec3,
}

impl Arm {
    fn length(&self) -> f32 {
        self.shoulder.distance(self.elbow) + self.elbow.distance(self.wrist)
    }

    /// A point `at` arm lengths from the head's axis at height `y`, so any
    /// avatar's hands meet its mouth.
    fn near_head(&self, y: f32, at: [f32; 3]) -> Vec3 {
        Vec3::new(self.head.x, y, self.head.z) + Vec3::from(at) * self.length()
    }

    /// Model-space turns of the shoulder and elbow from the bind pose that put
    /// the wrist at `target`, and where it ends up. `out` is the X direction
    /// away from the body. None when the arm has no length to solve with.
    fn solve(&self, out: f32, target: Vec3) -> Option<([Quat; 2], Vec3)> {
        let [upper, lower] = [self.elbow - self.shoulder, self.wrist - self.elbow];
        let [u, l] = [upper.length(), lower.length()];
        let reach = u + l;
        if !(u > 0.01 && l > 0.01 && reach.is_finite() && target.is_finite()) {
            return None;
        }
        // Keep the tea pose clear of a fully folded or locked elbow. Extreme
        // segment ratios can leave no usable range, so keep the clip instead.
        let near = (u - l).abs() + 0.01 * reach;
        let far = 0.98 * reach;
        if near > far {
            return None;
        }
        let to = target - self.shoulder;
        let pose = solve_two_bone_ik(&TwoBone {
            root: self.shoulder,
            mid: self.elbow,
            tip: self.wrist,
            target: self.shoulder + to.try_normalize()? * to.length().clamp(near, far),
            pole: Vec3::new(out, -1.1, -0.45), // Down and away from the ribs.
            soften: 1.,
            min_angle_rad: 0.,
            max_angle_rad: PI,
            weight: 1.,
        })?;
        // A tiny bend in a T-pose can give the solver an arbitrary hinge axis.
        // Follow the solved bones by shortest arcs, with the elbow in shoulder space.
        let shoulder =
            Quat::from_rotation_arc(upper / u, (pose.mid - self.shoulder).try_normalize()?);
        let fore = shoulder.inverse() * (pose.tip - pose.mid).try_normalize()?;
        let elbow = Quat::from_rotation_arc(lower / l, fore);
        Some(([shoulder, elbow], pose.tip))
    }

    fn along(&self) -> Vec3 {
        (self.wrist - self.elbow).normalize_or_zero()
    }
}

/// What a rig brings to a tea break. None of it changes after the bind.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reach {
    /// The left arm carries the saucer and the right one the cup.
    pub arms: [Arm; 2],
    /// Where the right index finger and thumb close on the handle, from the
    /// wrist. None on a hand without those bones.
    pub pinch: Option<Vec3>,
}

/// Both arms and the cup at one moment, in model space.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Hold {
    /// Turns of each shoulder, elbow and wrist from the bind pose.
    pub turns: [[Quat; 3]; 2],
    pub grip: f32,
    // The cup hand: its wrist in the bind pose and now, and its turn.
    bind: Vec3,
    wrist: Vec3,
    hand: Quat,
    // Undoes the lean of the trunk, so the cup stands upright on it.
    upright: Quat,
    // The foot of the cup on the saucer and now.
    seat: Vec3,
    foot: Vec3,
}

impl Reach {
    pub(crate) fn hold(&self, tea: &TeaBreak, trunk: Quat) -> Option<Hold> {
        self.at(tea.lift(), tea.tilt(), tea.grip(), trunk)
    }

    // The cup leads. Its foot runs from the saucer to the mouth, and the hand
    // goes wherever its pinch meets the handle.
    fn at(&self, lift: f32, tilt: f32, grip: f32, trunk: Quat) -> Option<Hold> {
        let upright = trunk.inverse();
        let [left, right] = &self.arms;
        let plate = left.near_head(left.shoulder.y, [0.18, -0.365, 0.487]);
        let ([shoulder, elbow], wrist) = left.solve(1., plate)?;
        // Half in the forearm and half in the wrist turns the left palm up.
        let twist = Quat::from_axis_angle(left.along(), -0.65);
        let saucer = [shoulder, elbow * twist, twist];
        let [along, down] = SAUCER_GRIP_M.to_array();
        let palm = shoulder * elbow * twist * twist;
        let seat =
            wrist + palm * (left.along() * along - Vec3::Y * down) + upright * Vec3::Y * SEAT_M;

        let lips = right.near_head(right.head.y, [-0.14, -0.1, 0.345]);
        let ([shoulder, elbow], wrist) = right.solve(-1., lips)?;
        let [along, down] = SIP_FOOT_M.to_array();
        let straight = right.along() * along - Vec3::Y * down;
        let lift = lift.clamp(0., 1.);
        let foot = seat.lerp(wrist + shoulder * elbow * straight, lift);

        let turn = |deg: Vec3| {
            let [yaw, pitch, roll] = deg.to_array().map(f32::to_radians);
            Quat::from_euler(EulerRot::YZX, yaw, pitch, roll)
        };
        let hand = turn(SEAT_HAND_DEG).slerp(turn(SIP_HAND_DEG), lift);
        let handle = foot + upright * Quat::from_rotation_x(-tilt) * CUP_HANDLE_M;
        let wrist = handle - hand * self.pinch.unwrap_or(straight) + STAND_OFF_M * (1. - grip);
        let ([shoulder, elbow], _) = right.solve(-1., wrist)?;
        // The roll about the forearm is shared with the elbow, like the left one.
        let bent = (shoulder * elbow).inverse() * hand;
        let bent = if bent.w < 0. { -bent } else { bent };
        let roll = 2. * bent.xyz().dot(right.along()).atan2(bent.w);
        let half = Quat::from_axis_angle(right.along(), roll / 2.);
        let cup = [shoulder, elbow * half, (half.inverse() * bent).normalize()];
        let turns = [saucer, cup];
        turns
            .iter()
            .flatten()
            .all(|q| q.is_normalized())
            .then_some(Hold {
                turns,
                grip,
                bind: right.wrist,
                wrist,
                hand,
                upright,
                seat,
                foot,
            })
    }
}

impl Hold {
    /// Where the posed hand carries the cup's foot, in world space: for a cup
    /// still on its saucer, and now. `moved` maps the hand from the bind pose
    /// to the world, so a trunk that leans or breathes takes the cup along. The
    /// cup itself stays upright apart from its sip.
    fn carried(&self, moved: &Affine3A, yaw: Quat, size: f32, tilt: f32) -> [Vec3; 2] {
        [(self.seat, 0.), (self.foot, tilt)].map(|(foot, tilt)| {
            let handle = Quat::from_rotation_x(-tilt) * CUP_HANDLE_M;
            let in_hand = self.hand.inverse() * (foot + self.upright * handle - self.wrist);
            moved.transform_point3(self.bind + in_hand) - yaw * handle * size
        })
    }
}

#[derive(Component, Clone, Copy)]
enum Ware {
    Cup,
    Saucer,
    Puff(u8),
}

/// Solo play only. The scripted suites compare frames, so they get no table.
pub(crate) fn register(app: &mut App) {
    let world = app.world();
    if world.contains_resource::<crate::qa::Suite>()
        || world.contains_resource::<crate::motion_qa::Run>()
    {
        return;
    }
    app.init_resource::<TeaBreak>()
        .add_systems(Startup, unpack)
        .add_systems(PreUpdate, drink.after(resolve))
        .add_systems(Update, lay)
        .add_systems(
            PostUpdate,
            serve
                .after(TransformSystems::Propagate)
                .before(VisibilitySystems::VisibilityPropagate),
        );
}

fn drink(
    time: Res<Time>,
    (keys, pad): (Res<ButtonInput<KeyCode>>, Res<PadState>),
    owner: Res<InputOwner>,
    mut tea: ResMut<TeaBreak>,
    mut cues: MessageWriter<Cue>,
    mut faces: Query<&mut Performance, With<PlayerRig>>,
    mut bodies: Query<&mut Response, With<PlayerRig>>,
) {
    // sample can run on either side of drink. Stop before toggling or landing the cup.
    let busy =
        !owner.gameplay() || pad.stick() != Vec2::ZERO || keys.any_pressed(CANCEL.iter().copied());
    if busy || (keys.just_pressed(KEY) && tea.clock.is_some()) {
        tea.set_if_neq(TeaBreak::default());
    } else if keys.just_pressed(KEY) {
        tea.start();
    } else if tea.clock.is_some() && tea.step(time.delta_secs()) {
        cues.write(Cue::TeaSip);
    }
    for mut face in &mut faces {
        face.calm = CALM * tea.weight();
    }
    for mut body in &mut bodies {
        body.gait.tea = tea.clock.is_some();
    }
}

fn cup(kit: &mut Kit) {
    use Finish::Plaster;
    let bowl = [
        (0., 0.),
        (0.02, 0.),
        (0.022, 0.008),
        (0.036, 0.028),
        (0.043, CUP_RIM_M),
        (0.039, CUP_RIM_M),
        (0.036, 0.046),
        (0., 0.046),
    ];
    kit.shape("cup", Plaster, |brush| {
        turned(brush, &bowl, Vec3::ZERO, PORCELAIN, 16);
        for (at, size) in [
            ([-0.048, 0.043, 0.], [0.026, 0.006, 0.007]),
            ([-0.046, 0.018, 0.], [0.032, 0.006, 0.007]),
        ] {
            cuboid(
                brush,
                Transform::from_translation(at.into()),
                size.into(),
                GLAZE,
            );
        }
        // Keep the outside grip at -63 mm. Pack the lower corner more
        // deeply than the upper one without adding a fourth handle solid.
        extrude(
            brush,
            &[
                Vec2::new(-0.063, 0.016),
                Vec2::new(-0.04576, 0.016),
                Vec2::new(-0.05176, 0.046),
                Vec2::new(-0.063, 0.046),
            ],
            &[[0, 1, 2], [0, 2, 3]],
            [-0.0035, 0.0035],
            Transform::IDENTITY,
            |_| GLAZE,
        );
        let tea = [(0., 0.044), (0.0352, 0.044), (0.0352, 0.0465), (0., 0.0465)];
        turned(brush, &tea, Vec3::ZERO, TEA, 16);
        let band = [(0., 0.026), (0.0358, 0.026), (0.0378, 0.032), (0., 0.032)];
        turned(brush, &band, Vec3::ZERO, GLAZE, 16);
    });
}

fn saucer(kit: &mut Kit) {
    let dish = [
        (0., 0.),
        (0.034, 0.),
        (0.068, 0.012),
        (0.066, 0.015),
        (0.034, SEAT_M),
        (0., SEAT_M),
    ];
    kit.shape("saucer", Finish::Plaster, |brush| {
        turned(brush, &dish, Vec3::ZERO, PORCELAIN, 20);
    });
}

/// A reclaimed case lid under one setting. `lay` paints the iron batch as
/// timber, so the mat needs no batch of its own.
fn mat(kit: &mut Kit) {
    let half = MAT_SIDE_M / 2.;
    let outline = [
        Vec2::new(-half, 0.),
        Vec2::new(half, 0.),
        Vec2::new(half, MAT_THICK_M),
        Vec2::new(-half, MAT_THICK_M),
    ];
    kit.shape("case-lid mat", Finish::Iron, |brush| {
        // The worn end faces -X, which both settings turn to the table's rim.
        extrude(
            brush,
            &outline,
            &fan(4),
            [-half, half],
            Transform::IDENTITY,
            |normal| if normal.x < -0.5 { LID_END } else { WOOD },
        );
    });
}

fn teapot(brush: &mut Brush) {
    let body = [
        (0., 0.),
        (0.05, 0.),
        (0.052, 0.01),
        (0.083, 0.045),
        (0.086, 0.07),
        (0.066, 0.108),
        (0.042, 0.12),
        (0., 0.12),
    ];
    let lid = [
        (0., 0.116),
        (0.047, 0.116),
        (0.045, 0.124),
        (0.014, 0.137),
        (0.008, 0.144),
        (0.014, 0.155),
        (0., 0.162),
    ];
    let band = [(0., 0.055), (0.0868, 0.055), (0.0875, 0.066), (0., 0.066)];
    for (profile, rgb) in [(&body[..], PORCELAIN), (&lid, GLAZE), (&band, GLAZE)] {
        turned(brush, profile, Vec3::ZERO, rgb, 18);
    }
    let bars = [
        // Spout, then the handle opposite.
        ([0.093, 0.062, 0.], -0.75, [0.026, 0.07, 0.024], PORCELAIN),
        ([0.127, 0.1, 0.], -0.4, [0.017, 0.045, 0.017], PORCELAIN),
        ([-0.094, 0.1, 0.], 1.4, [0.013, 0.055, 0.016], GLAZE),
        ([-0.121, 0.069, 0.], 0.1, [0.013, 0.066, 0.016], GLAZE),
        ([-0.1, 0.034, 0.], -1.1, [0.013, 0.053, 0.016], GLAZE),
    ];
    for (at, lean, size, rgb) in bars {
        let pose =
            Transform::from_translation(at.into()).with_rotation(Quat::from_rotation_z(lean));
        cuboid(brush, pose, size.into(), rgb);
    }
}

fn moved(part: Part, by: Transform) -> Part {
    Part {
        mesh: part.mesh.transformed_by(by),
        ..part
    }
}

/// The table in metres, one part per finish.
fn table() -> Vec<Part> {
    let mut kit = Kit::default();
    let (top, radius) = (TABLE_TOP_M, TABLE_RADIUS_M);
    kit.shape("tea table", Finish::Iron, |brush| {
        // The foot runs below ground so a slope never opens a gap under it.
        let post = [
            (0., -0.2),
            (0.16, -0.2),
            (0.16, 0.025),
            (0.06, 0.06),
            (0.028, 0.12),
            (0.028, 0.32),
            (0.045, 0.35),
            (0.028, 0.38),
            (0.028, 0.62),
            (0.13, top - 0.03),
            (0., top - 0.03),
        ];
        lathe(brush, &post, Vec3::ZERO, IRON);
        for (inset, low, high, rgb) in [(0., 0.03, 0.006, IRON), (0.012, 0.012, 0.003, TRIM)] {
            let r = radius - inset;
            let sheet = [
                (0., top - low),
                (r, top - low),
                (r, top - high),
                (0., top - high),
            ];
            turned(brush, &sheet, Vec3::ZERO, rgb, 28);
        }
    });
    kit.shape("tea cloth", Finish::Plaster, |brush| {
        let r = radius - 0.035;
        let cloth = [(0., top - 0.02), (r, top - 0.02), (r, top), (0., top)];
        turned(brush, &cloth, Vec3::ZERO, PORCELAIN, 28);
    });
    let set = |at: [f32; 3], yaw: f32| {
        Transform::from_translation(Vec3::Y * top + Vec3::from(at))
            .with_rotation(Quat::from_rotation_y(yaw))
    };
    let mut ware = Kit::default();
    ware.shape("teapot", Finish::Plaster, teapot);
    kit.0.extend(
        ware.0
            .into_iter()
            .map(|p| moved(p, set([0.06, 0., -0.09], 0.5))),
    );
    for (at, yaw) in SETTINGS {
        for (model, lift) in [
            (mat as fn(&mut Kit), 0.),
            (saucer, MAT_THICK_M),
            (cup, MAT_THICK_M + SEAT_M),
        ] {
            let mut ware = Kit::default();
            model(&mut ware);
            let pose = set([at[0], lift, at[1]], yaw);
            kit.0.extend(ware.0.into_iter().map(|p| moved(p, pose)));
        }
    }
    batch(kit.0.iter())
}

/// None where a house would stand over the table or the practice dummy is near.
fn site(valley: &Valley, centre: Vec2, dummy: Option<Vec2>) -> Option<Vec3> {
    let xz = centre + TABLE_M;
    let apart = dummy.is_none_or(|dummy| dummy.distance(xz) >= DUMMY_GAP_M);
    (apart && valley.clear(xz)).then(|| valley.point(xz))
}

/// `stream` despawns the last region's table along with its other visuals.
fn lay(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut paints: ResMut<Assets<Paint>>,
    valley: Option<Res<Valley>>,
    journal: Res<RegionJournal>,
    bout: Option<Res<Bout>>,
) {
    let Some(valley) = valley.filter(|valley| valley.is_changed()) else {
        return;
    };
    let centre = Vec3::from_array(journal.sim().plaza().metres()).xz();
    // `practice::stage` has already placed this region's dummy.
    let dummy = bout.map(|bout| Vec3::from_array(bout.centre.metres()).xz());
    let Some(at) = site(&valley, centre, dummy) else {
        return;
    };
    for part in table() {
        let paint = if part.finish == Finish::Iron {
            Paint::TIMBER
        } else {
            Paint::PLASTER
        };
        commands.spawn((
            RegionVisual,
            Name::new("tea table"),
            Mesh3d(meshes.add(part.mesh)),
            MeshMaterial3d(paints.add(paint)),
            Transform::from_translation(at),
        ));
    }
}

// A disc that fades to nothing at its rim, so a puff has no outline.
fn puff() -> Mesh {
    const RIM: u32 = 20;
    let rim = (0..RIM).map(|i| Vec2::from_angle(TAU * i as f32 / RIM as f32).extend(0.));
    let positions: Vec<_> = std::iter::once(Vec3::ZERO).chain(rim).collect();
    let mut colors = vec![[1., 1., 1., 0.]; positions.len()];
    colors[0][3] = 1.;
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, vec![Vec3::Z; positions.len()])
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors)
    .with_inserted_indices(Indices::U32(
        (0..RIM)
            .flat_map(|i| [0, i + 1, (i + 1) % RIM + 1])
            .collect(),
    ))
}

/// The traveler's own cup, hidden until a break starts.
fn unpack(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut paints: ResMut<Assets<Paint>>,
    mut standard: ResMut<Assets<StandardMaterial>>,
) {
    let glaze = paints.add(Paint::PLASTER);
    for (ware, model) in [(Ware::Cup, cup as fn(&mut Kit)), (Ware::Saucer, saucer)] {
        let mut kit = Kit::default();
        model(&mut kit);
        for part in batch(kit.0.iter()) {
            commands.spawn((
                ware,
                Mesh3d(meshes.add(part.mesh)),
                MeshMaterial3d(glaze.clone()),
                Transform::default(),
                Visibility::Hidden,
            ));
        }
    }
    let disc = meshes.add(puff());
    let steam = standard.add(StandardMaterial {
        base_color: Color::linear_rgba(1., 0.98, 0.94, 0.3),
        unlit: true,
        alpha_mode: AlphaMode::Blend,
        cull_mode: None,
        ..default()
    });
    for i in 0..PUFFS {
        commands.spawn((
            Ware::Puff(i),
            Mesh3d(disc.clone()),
            MeshMaterial3d(steam.clone()),
            Transform::default(),
            Visibility::Hidden,
            NotShadowCaster,
            NotShadowReceiver,
        ));
    }
}

/// The held saucer and cup. The cup's seat grows with the saucer, so it never
/// hangs over the well while the pair scales in. `carried` is where the hand
/// would have the cup at rest and has it now.
fn held_wares(
    yaw: Quat,
    size: f32,
    saucer: Vec3,
    carried: [Vec3; 2],
    tea: &TeaBreak,
) -> [Transform; 2] {
    let seat = saucer + Vec3::Y * SEAT_M * size;
    let [rest, now] = carried;
    // Exactly on the saucer at rest and in the hand once raised. In between,
    // what the two arms disagree on fades out.
    let cup = seat.lerp(rest, tea.lift()) + (now - rest);
    let pose = |at, turn| {
        Transform::from_translation(at)
            .with_rotation(turn)
            .with_scale(Vec3::splat(size))
    };
    // The rim tips back toward the mouth.
    [
        pose(saucer, yaw),
        pose(cup, yaw * Quat::from_rotation_x(-tea.tilt())),
    ]
}

// Runs on propagated transforms so the cup stays in the hand on every frame.
// These roots have no parent or children, so both transforms are set together.
fn serve(
    time: Res<Time>,
    tea: Res<TeaBreak>,
    rigs: Query<(Entity, &Skeleton), With<PlayerRig>>,
    camera: Query<&Transform, (With<Chase>, Without<Ware>)>,
    globals: Query<&GlobalTransform, Without<Ware>>,
    mut wares: Query<(&Ware, &mut Transform, &mut GlobalTransform, &mut Visibility)>,
) {
    let weight = tea.weight();
    let held = (weight > 0.)
        .then(|| {
            let (root, rig) = rigs.iter().next()?;
            let root = globals.get(root).ok()?.compute_transform();
            let scale = root.scale.y;
            let (saucer, hand, trunk) = rig.tea_hands(|e| globals.get(e).ok().copied())?;
            let hold = rig.tea_hold(&tea, root.rotation.inverse() * trunk)?;
            let size = scale * weight;
            let carried = hold.carried(&hand, root.rotation, size, tea.tilt());
            let wares = held_wares(root.rotation, size, saucer, carried, &tea);
            wares
                .iter()
                .all(|w| w.translation.is_finite())
                .then_some((root.rotation, scale, wares))
        })
        .flatten();
    let facing = camera.iter().next().map_or(Quat::IDENTITY, |c| c.rotation);
    for (ware, mut local, mut global, mut shown) in &mut wares {
        let Some((yaw, scale, [saucer, cup])) = held else {
            shown.set_if_neq(Visibility::Hidden);
            continue;
        };
        let size = Vec3::splat(scale * weight);
        *local = match *ware {
            Ware::Saucer => saucer,
            Ware::Cup => cup,
            Ware::Puff(i) => {
                let slot = f32::from(i) / f32::from(PUFFS);
                let age = (time.elapsed_secs_wrapped() / PUFF_S + slot).fract();
                let drift = 0.012 * (TAU * (age * 0.8 + slot * 3.)).sin();
                let at = Vec3::new(drift, CUP_RIM_M + PUFF_RISE_M * age, 0.);
                let grown = (PI * age).sin() * (0.014 + 0.022 * age);
                Transform::from_translation(cup.translation + yaw * at * scale)
                    .with_rotation(facing)
                    .with_scale(size * grown.max(0.001))
            }
        };
        *global = GlobalTransform::from(*local);
        shown.set_if_neq(Visibility::Inherited);
    }
}

/// The saucer and the cup as drawn. None while they are put away.
#[cfg(test)]
pub(crate) fn shown(world: &mut World) -> Option<[Transform; 2]> {
    let mut out = [None; 2];
    let mut wares = world.query::<(&Ware, &Transform, &Visibility)>();
    for (ware, at, shown) in wares.iter(world) {
        let slot = match ware {
            Ware::Saucer => 0,
            Ware::Cup => 1,
            Ware::Puff(_) => continue,
        };
        out[slot] = (*shown != Visibility::Hidden).then_some(*at);
    }
    Some([out[0]?, out[1]?])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facade::tests::{vectors, volume};
    use elnath_sim::Simulation;

    const DT_S: f32 = 1. / 60.;

    fn started() -> TeaBreak {
        let mut tea = TeaBreak::default();
        tea.start();
        tea
    }

    // Bind positions from the bundled traveler.
    fn arm(right: bool, size: f32) -> Arm {
        let out = if right { -size } else { size };
        Arm {
            shoulder: Vec3::new(0.165 * out, 1.26 * size, 0.),
            elbow: Vec3::new(0.426 * out, 1.26 * size, 0.),
            wrist: Vec3::new(0.658 * out, 1.26 * size, 0.),
            head: Vec3::Y * 1.41 * size,
        }
    }

    // Yura's wrist is 1 mm above the elbow in the unscaled bind pose.
    fn yura(right: bool, size: f32) -> Arm {
        let out = if right { -1. } else { 1. };
        Arm {
            shoulder: Vec3::new(0.1154 * out, 1.3009, -0.0292) * size,
            elbow: Vec3::new(0.3353 * out, 1.3009, -0.0292) * size,
            wrist: Vec3::new(0.5542 * out, 1.3019, -0.0293) * size,
            head: Vec3::new(0., 1.4184, -0.0059) * size,
        }
    }

    // Where the closed index finger and thumb of each avatar meet, from
    // `Hands::bind` on the same bones as `tea_grip_tests`.
    const TRAVELER_PINCH: Vec3 = Vec3::new(-0.0389, -0.0229, 0.0402);
    const YURA_PINCH: Vec3 = Vec3::new(-0.0522, -0.0437, 0.0457);

    // The traveler, then Yura, as if the whole body had been modelled at `size`.
    fn rigs(size: f32) -> [Reach; 2] {
        [
            ([arm(false, size), arm(true, size)], TRAVELER_PINCH),
            ([yura(false, size), yura(true, size)], YURA_PINCH),
        ]
        .map(|(arms, pinch)| Reach {
            arms,
            pinch: Some(pinch * size),
        })
    }

    fn posed(arm: &Arm, [shoulder, elbow, _]: [Quat; 3]) -> [Vec3; 2] {
        let bend = arm.shoulder + shoulder * (arm.elbow - arm.shoulder);
        [bend, bend + shoulder * elbow * (arm.wrist - arm.elbow)]
    }

    #[test]
    fn walking_with_tea_is_allocation_free() {
        let mut app = crate::live::tests::client();
        let world = app.world_mut();
        let mut pad = Gamepad::default();
        pad.analog_mut().set(GamepadAxis::LeftStickX, 1.);
        world.spawn(pad);
        world.spawn((PlayerRig, Performance::seeded(1), Response::default()));
        let mut read = IntoSystem::into_system(crate::input::read_pad);
        read.initialize(world);
        read.run((), world).unwrap();
        let mut system = IntoSystem::into_system(drink);
        system.initialize(world);
        system.run((), world).unwrap();
        let start = std::time::Instant::now();
        let allocations = crate::heap::allocs(|| {
            for _ in 0..10_000 {
                world.resource_mut::<TeaBreak>().start();
                system.run((), world).unwrap();
            }
        });
        eprintln!("10,000 walking frames: {:?}", start.elapsed());
        assert_eq!(allocations, 0);
    }

    #[test]
    fn stick_movement_wins_over_tea_in_either_system_order() {
        use crate::input::read_pad;
        use crate::live::{Controls, InputState, sample};
        use elnath_sim::{MM_PER_TICK, RegionIntent};
        use std::time::Duration;

        let mut app = crate::live::tests::client();
        let world = app.world_mut();
        let pad = world.spawn(Gamepad::default()).id();
        let rig = world
            .spawn((PlayerRig, Performance::seeded(1), Response::default()))
            .id();
        world.query::<&mut Chase>().single_mut(world).unwrap().yaw = 0.;
        world
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(50));
        let set_stick = |world: &mut World, x| {
            world
                .get_mut::<Gamepad>(pad)
                .unwrap()
                .analog_mut()
                .set(GamepadAxis::LeftStickX, x);
        };
        for sample_first in [true, false] {
            let mut schedule = Schedule::default();
            if sample_first {
                schedule.add_systems((read_pad, sample, drink).chain());
            } else {
                schedule.add_systems((read_pad, drink, sample).chain());
            }
            for (raw, walking) in [(0., false), (0.14, false), (0.16, true), (1., true)] {
                set_stick(world, raw);
                for landing in [false, true] {
                    for toggle in [false, true] {
                        let case = (sample_first, raw, landing, toggle);
                        let mut keys = world.resource_mut::<ButtonInput<KeyCode>>();
                        keys.reset_all();
                        if toggle {
                            keys.press(KEY);
                        }
                        let before = CLINK_S - 0.025;
                        world.resource_mut::<TeaBreak>().clock =
                            landing.then_some([SETTLE_S, before]);
                        world.get_mut::<Performance>(rig).unwrap().calm = CALM;
                        world.get_mut::<Response>(rig).unwrap().gait.tea = true;
                        world.resource_mut::<Messages<Cue>>().clear();
                        schedule.run(world);

                        let clink = !walking && landing && !toggle;
                        let expected = if clink {
                            Some([SETTLE_S, before + 0.05])
                        } else if !walking && !landing && toggle {
                            Some([0.; 2])
                        } else {
                            None
                        };
                        let heard = world
                            .resource_mut::<Messages<Cue>>()
                            .drain()
                            .filter(|cue| *cue == Cue::TeaSip)
                            .count();
                        assert_eq!(heard, usize::from(clink), "{case:?}");
                        assert_eq!(world.resource::<TeaBreak>().clock, expected, "{case:?}");
                        assert_eq!(
                            world.get::<Performance>(rig).unwrap().calm,
                            if clink { CALM } else { 0. },
                            "{case:?}"
                        );
                        assert_eq!(
                            world.get::<Response>(rig).unwrap().gait.tea,
                            expected.is_some(),
                            "{case:?}"
                        );

                        // The smallest walk is sub-millimetre and truncates to an idle intent.
                        let stick = world.resource::<PadState>().stick();
                        assert_eq!(stick.x > 0., walking, "{case:?}");
                        let dx = (stick.x * MM_PER_TICK as f32) as i16;
                        let intent = world.resource_scope(|world, mut controls: Mut<Controls>| {
                            let journal = world.resource::<RegionJournal>();
                            let input = InputState {
                                at: journal.sim().actor(0).unwrap(),
                                pack: journal.sim().inventory(0).unwrap(),
                                nearby: None,
                                offer: journal.offer(None),
                                settling: false,
                            };
                            controls.intent(input, world.resource::<Valley>()).unwrap()
                        });
                        assert_eq!(intent, RegionIntent::Move([dx, 0, 0]), "{case:?}");
                    }
                }
            }
            set_stick(world, 0.);
            world.resource_mut::<ButtonInput<KeyCode>>().reset_all();
            schedule.run(world);
            assert_eq!(world.resource::<TeaBreak>().clock, None);
            world.resource_mut::<ButtonInput<KeyCode>>().press(KEY);
            schedule.run(world);
            assert_eq!(*world.resource::<TeaBreak>(), started());
        }
    }

    #[test]
    fn one_clink_per_sip_at_any_step() {
        for hz in [30, 60, 144] {
            let mut tea = started();
            let sips = (0..(CYCLE_S * 3.) as usize * hz + hz)
                .filter(|_| tea.step(1. / hz as f32))
                .count();
            assert_eq!(sips, 3, "{hz} Hz");
        }
        // A stall cannot skip or double a clink. Bad steps do not move time.
        let mut tea = started();
        let mut steps = 0;
        while !tea.step(f32::MAX) {
            steps += 1;
            assert!(steps < 100);
        }
        assert_eq!(steps, (CLINK_S / MAX_STEP_S).ceil() as usize - 1);
        let still = tea;
        for dt in [0., -1., f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(!tea.step(dt));
            assert_eq!(tea, still, "{dt}");
        }
        let mut idle = TeaBreak::default();
        assert!(!idle.step(9.));
        assert_eq!([idle.weight(), idle.lift(), idle.tilt()], [0.; 3]);
    }

    #[test]
    fn the_cup_rises_smoothly_and_is_down_at_the_clink() {
        let mut tea = started();
        assert_eq!([tea.weight(), tea.lift()], [0.; 2]);
        let (mut last, mut peak) = ([0.; 2], 0_f32);
        for _ in 0..(CYCLE_S * 2. / DT_S) as usize {
            let landed = tea.step(DT_S);
            let now = [tea.weight(), tea.lift()];
            for (a, b) in now.into_iter().zip(last) {
                assert!((0. ..=1.).contains(&a) && (a - b).abs() < 0.04);
            }
            assert!((0. ..=0.5).contains(&tea.tilt()));
            // It only tips at the mouth.
            assert!(tea.tilt() < 1e-6 || tea.lift() > 0.99);
            assert!(!landed || tea.lift() < 1e-3);
            peak = peak.max(tea.lift());
            last = now;
        }
        assert!(peak > 0.999 && last[0] == 1.);
    }

    #[test]
    fn the_grip_closes_before_the_cup_leaves_and_opens_after_it_lands() {
        let mut tea = started();
        for tick in 1..=336 * 3 {
            tea.step(DT_S);
            let sip = tick % 336;
            assert!((0. ..=1.).contains(&tea.grip()));
            assert_eq!(tea.grip() > 1. - 1e-6, (51..=279).contains(&sip), "{tick}");
            assert_eq!(tea.grip() > 1e-6, (31..300).contains(&sip), "{tick}");
            assert!(tea.lift() == 0. || (54..=276).contains(&sip), "{tick}");
        }
        assert_eq!(TeaBreak::default().grip(), 0.);
    }

    #[test]
    fn the_handle_constant_is_the_middle_of_the_outer_bar() {
        let mut kit = Kit::default();
        cup(&mut kit);
        // Where the handle's surface crosses the height of its middle. The bowl
        // and the two short bars do not reach out this far.
        let points = vectors(&kit.0[0].mesh, Mesh::ATTRIBUTE_POSITION);
        let (mut low, mut high) = (Vec3::MAX, Vec3::MIN);
        for tri in points.as_chunks::<3>().0 {
            for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
                let t = (CUP_HANDLE_M.y - a.y) / (b.y - a.y);
                let p = a.lerp(b, t);
                if (0. ..=1.).contains(&t) && p.x < -0.045 {
                    low = low.min(p);
                    high = high.max(p);
                }
            }
        }
        let middle = (low + high) / 2.;
        assert!(middle.distance(CUP_HANDLE_M) < 1e-4, "{low} {high}");
    }

    #[test]
    fn both_hands_meet_their_targets_on_every_size_of_rig() {
        for size in [0.6, 1., 1.4] {
            for (rig, mouth) in rigs(size).into_iter().zip([1.45, 1.458]) {
                let mouth = Vec3::new(0., mouth, 0.11) * size;
                let hand = |lift, side: usize| {
                    let hold = rig.at(lift, 0., 1., Quat::IDENTITY).unwrap();
                    posed(&rig.arms[side], hold.turns[side])
                };
                let [low, high] = [0., 1.].map(|lift| hand(lift, 1));
                let [_, plate] = hand(0., 0);
                assert!(high[1].distance(mouth) < 0.19 * size, "{high:?}");
                assert!(low[1].distance(plate) < 0.29 * size, "{low:?} {plate}");
                assert!(high[1].y - low[1].y > 0.2 * size);
                let mut last = low;
                for i in 0..=50 {
                    let next = hand(i as f32 / 50., 1);
                    // Neither joint snaps, enters the chest or rises past the chin.
                    for (a, b) in next.into_iter().zip(last) {
                        assert!(a.distance(b) < 0.025 * size);
                    }
                    assert!(next[0].x < -0.16 * size, "{next:?}");
                    assert!(
                        next[0].y < 1.36 * size && next[1].z > 0.08 * size,
                        "{next:?}"
                    );
                    last = next;
                }
                assert_eq!(hand(0., 0), hand(1., 0));
            }
        }
    }

    #[test]
    fn tea_wrists_track_the_original_targets_with_elbows_on_the_pole_side() {
        // Model-space metres for the unscaled rigs: the left wrist, then the
        // foot of the cup on the saucer and at the mouth. The raised foot is
        // where the cup stood when the hand still held it by the bowl.
        let targets = [
            [
                Vec3::new(0.08874, 1.080055, 0.240091),
                Vec3::new(0.036356, 1.128218, 0.283777),
                Vec3::new(0.006272, 1.408466, 0.156873),
            ],
            [
                Vec3::new(0.0789844, 1.1407372, 0.2077967),
                Vec3::new(0.028891, 1.180487, 0.259745),
                Vec3::new(0.01549, 1.418842, 0.16025),
            ],
        ];
        for size in [0.6, 1., 1.4] {
            for (rig, [saucer, seat, sip]) in rigs(size).into_iter().zip(targets) {
                for step in 0..=50 {
                    let lift = step as f32 / 50.;
                    for (tilt, grip) in [(0., 1.), (0.5, 1.), (0., 0.)] {
                        let hold = rig.at(lift, tilt, grip, Quat::IDENTITY).unwrap();
                        let [left, right] = [0, 1].map(|i| posed(&rig.arms[i], hold.turns[i]));
                        assert!(left[1].distance(saucer * size) < 1e-6, "{left:?}");

                        // The cup leads. At size 1 its path is the old one.
                        if size == 1. {
                            let path = seat.lerp(sip, lift);
                            assert!(hold.foot.distance(path) < 1e-4, "{} {path}", hold.foot);
                            // The point of the rim at the lips, against today's.
                            let rim = |foot| {
                                foot + Quat::from_rotation_x(-tilt)
                                    * Vec3::new(0., CUP_RIM_M, -0.043)
                            };
                            assert!(rim(hold.foot).distance(rim(path)) < 0.001);
                        }
                        // The hand follows: its pinch is on the handle, or waits
                        // outside it while open.
                        let [s, e, w] = hold.turns[1];
                        let pinch = right[1] + s * e * w * rig.pinch.unwrap();
                        let handle = hold.foot + Quat::from_rotation_x(-tilt) * CUP_HANDLE_M;
                        let want = handle + STAND_OFF_M * (1. - grip);
                        assert!(pinch.distance(want) < 1e-5, "{pinch} vs {want}");
                        // The handle points at the wrist with no yaw on the cup.
                        let to = (right[1] - hold.foot).xz().normalize();
                        assert!(to.dot(Vec2::NEG_X) > 20_f32.to_radians().cos(), "{to}");

                        for (i, [elbow, wrist]) in [left, right].into_iter().enumerate() {
                            let arm = &rig.arms[i];
                            let pole = Vec3::new([1., -1.][i], -1.1, -0.45);
                            let aim = (wrist - arm.shoulder).normalize();
                            let side = (elbow - arm.shoulder).reject_from_normalized(aim);
                            let expected = pole.reject_from_normalized(aim);
                            assert!(side.normalize().dot(expected.normalize()) > 0.99999);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_cup_hand_is_thumb_up_and_shares_its_roll_with_the_forearm() {
        for size in [0.6, 1., 1.4] {
            for rig in rigs(size) {
                let along = rig.arms[1].along();
                let (mut swing, mut roll) = (0_f32, 0_f32);
                let mut last: Option<[Quat; 3]> = None;
                for step in 0..=50 {
                    let lift = step as f32 / 50.;
                    let hold = rig.at(lift, 0., 1., Quat::IDENTITY).unwrap();
                    let [s, e, w] = hold.turns[1];
                    let hand = s * e * w;
                    assert!(hand.dot(hold.hand).abs() > 1. - 1e-5);
                    // Right hand: palm -Y and thumb +Z in the bind pose.
                    let thumb = (hand * Vec3::Z).y;
                    assert!(thumb > 0.65 - 0.4 * lift, "{lift}: {thumb}");
                    let palm = hand * Vec3::NEG_Y;
                    assert!(palm.x > 0.8, "{lift}: {palm}");
                    let about = |q: Quat| 2. * (q.xyz().dot(along) / q.w).atan();
                    swing = swing.max((w * along).angle_between(along));
                    roll = roll.max(about(w).abs());
                    // Half of the roll, as on the left. The elbow's own turn is
                    // a shortest arc and has none.
                    let fore = (e * along).normalize();
                    let bend = Quat::from_rotation_arc(along, fore);
                    let share = about(bend.inverse() * e);
                    let bent = bend.inverse() * e * w;
                    assert!((about(bent) - 2. * share).abs() < 0.02, "{share}");
                    if let Some(last) = last {
                        for (a, b) in hold.turns[1].into_iter().zip(last) {
                            assert!(a.angle_between(b).to_degrees() < 5.);
                        }
                    }
                    last = Some(hold.turns[1]);
                }
                let [swing, roll] = [swing, roll].map(f32::to_degrees);
                println!("{size}x wrist swing {swing:.1}, roll {roll:.1}");
                // A smaller body gets the same cup here, which asks more of it.
                let [most_swing, most_roll] = if size < 1. { [50., 50.] } else { [45., 36.] };
                assert!(swing < most_swing && roll < most_roll, "{swing} {roll}");
            }
        }
    }

    #[test]
    fn yura_keeps_the_saucer_palm_up_and_both_grips_steady() {
        for size in [1., 0.6, 1.4] {
            let [_, rig] = rigs(size);
            // Her wrist is a millimetre above the elbow in the bind pose. That
            // must not turn into a tilt of either hand.
            let mut straight = rig;
            for arm in &mut straight.arms {
                arm.wrist.y = arm.elbow.y;
                arm.wrist.z = arm.elbow.z;
            }
            for step in 0..=50 {
                let lift = step as f32 / 50.;
                let [a, b] =
                    [rig, straight].map(|rig| rig.at(lift, 0., 1., Quat::IDENTITY).unwrap());
                let [s, e, w] = a.turns[0];
                let palm_y = (s * e * w * -Vec3::Y).y;
                assert!(palm_y > 0.8, "{size}x palm Y = {palm_y}");
                for side in 0..2 {
                    let [s, e, w] = a.turns[side];
                    let [s0, e0, w0] = b.turns[side];
                    for (q, q0) in [(s, s0), (s * e, s0 * e0), (s * e * w, s0 * e0 * w0)] {
                        let degrees = q.angle_between(q0).to_degrees();
                        assert!(degrees < 2., "{size}x side {side} lift={lift}: {degrees}°");
                    }
                }
                assert!(a.seat.distance(b.seat) < 0.001 && a.foot.distance(b.foot) < 0.001);
            }
        }
    }

    #[test]
    fn a_leaning_trunk_takes_the_cup_along_and_keeps_it_upright() {
        let yaw = Quat::from_rotation_y(0.7);
        for rig in rigs(1.) {
            for lean in [0., 0.1, -0.15] {
                let body = Affine3A::from_scale_rotation_translation(
                    Vec3::splat(1.3),
                    yaw * Quat::from_rotation_z(lean) * Quat::from_rotation_x(lean / 2.),
                    Vec3::new(4., 1., -2.),
                );
                for (lift, tilt) in [(0., 0.), (0.4, 0.), (1., 0.), (1., 0.5)] {
                    let trunk = yaw.inverse() * body.to_scale_rotation_translation().1;
                    let hold = rig.at(lift, tilt, 1., trunk).unwrap();
                    let [s, e, w] = hold.turns[1];
                    let [_, wrist] = posed(&rig.arms[1], hold.turns[1]);
                    let moved = body
                        * Affine3A::from_rotation_translation(s * e * w, wrist)
                        * Affine3A::from_translation(-rig.arms[1].wrist);
                    let [rest, now] = hold.carried(&moved, yaw, 1.3, tilt);
                    // Both arms agree on where the saucer is, at any lean.
                    assert!(rest.distance(body.transform_point3(hold.seat)) < 1e-4);
                    let turn = yaw * Quat::from_rotation_x(-tilt);
                    let handle = now + turn * CUP_HANDLE_M * 1.3;
                    let pinch = moved.transform_point3(rig.arms[1].wrist + rig.pinch.unwrap());
                    assert!(handle.distance(pinch) < 1e-4, "{handle} {pinch}");
                    assert!(now.distance(body.transform_point3(hold.foot)) < 1e-4);
                }
            }
        }
    }

    #[test]
    fn unreachable_and_pole_aligned_tea_targets_keep_a_finite_bend() {
        for size in [0.6, 1., 1.4] {
            for right in [false, true] {
                let arm = arm(right, size);
                let out = if right { -1. } else { 1. };
                let reach = arm.length();
                let bend = |target| {
                    let ([shoulder, elbow], tip) = arm.solve(out, target).unwrap();
                    let [bend, wrist] = posed(&arm, [shoulder, elbow, Quat::IDENTITY]);
                    assert!(bend.is_finite() && wrist.distance(tip) < 1e-6);
                    wrist
                };
                let wrist = bend(arm.shoulder + Vec3::new(0., -0.3, 4.) * size);
                assert!((wrist.distance(arm.shoulder) - 0.98 * reach).abs() < 1e-6);
                // The target lies on the elbow pole.
                let target = arm.shoulder + Vec3::new(out, -1.1, -0.45) * (0.3 * reach);
                assert!(bend(target).distance(target) < 1e-6);
            }
        }
    }

    #[test]
    fn holding_tea_never_allocates() {
        let rigs = rigs(1.);
        let mut tea = started();
        let allocs = crate::heap::allocs(|| {
            for _ in 0..400 {
                tea.step(DT_S);
                for rig in &rigs {
                    let hold = rig.hold(&tea, Quat::IDENTITY).unwrap();
                    let moved = Affine3A::from_translation(Vec3::Y);
                    let carried = hold.carried(&moved, Quat::IDENTITY, 1., tea.tilt());
                    std::hint::black_box(held_wares(Quat::IDENTITY, 1., Vec3::ZERO, carried, &tea));
                }
            }
        });
        assert_eq!(allocs, 0);
    }

    #[test]
    fn arms_without_a_usable_length_keep_the_clip() {
        for size in [0.6, 1., 1.4] {
            for rig in rigs(size) {
                for side in 0..2 {
                    let good = rig.arms[side];
                    for bad in [
                        Arm {
                            elbow: good.shoulder,
                            ..good
                        },
                        Arm {
                            wrist: good.elbow,
                            ..good
                        },
                        Arm {
                            wrist: good.elbow + 30. * Vec3::X,
                            ..good
                        },
                        Arm {
                            wrist: Vec3::NAN,
                            ..good
                        },
                        Arm {
                            head: Vec3::INFINITY,
                            ..good
                        },
                    ] {
                        let mut broken = rig;
                        broken.arms[side] = bad;
                        assert!(broken.at(1., 0., 1., Quat::IDENTITY).is_none(), "{bad:?}");
                    }
                }
                // A hand without finger bones still takes the cup.
                for pinch in [rig.pinch, None] {
                    for lift in [-9., 0., 0.5, 1., 9.] {
                        let hold = Reach { pinch, ..rig }
                            .at(lift, 0., 1., Quat::IDENTITY)
                            .unwrap();
                        for q in hold.turns.into_iter().flatten() {
                            assert!(q.is_finite() && q.is_normalized());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn carried_props_cup_packs_the_lower_handle_without_moving_the_grip() {
        let mut kit = Kit::default();
        cup(&mut kit);
        assert_eq!(kit.0.len(), 1);
        assert_eq!(batch(kit.0.iter()).len(), 1);
        let mesh = &kit.0[0].mesh;
        assert!(volume(mesh).unwrap() > 0.);
        let points = vectors(mesh, Mesh::ATTRIBUTE_POSITION);
        let normals = vectors(mesh, Mesh::ATTRIBUTE_NORMAL);
        // Same 16-sided bowl, three handle solids, tea and painted band.
        assert_eq!(points.len(), (192 + 3 * 12 + 64 + 64) * 3);
        assert_eq!(normals.len(), points.len());
        let mut start = 0;
        for triangles in [192, 12, 12, 12, 64, 64] {
            let end = start + triangles * 3;
            let mut signed = 0.;
            for i in (start..end).step_by(3) {
                let [a, b, c] = [points[i], points[i + 1], points[i + 2]];
                let face = (b - a).cross(c - a);
                signed += a.dot(face);
                for n in &normals[i..i + 3] {
                    assert!(n.is_normalized() && n.dot(face.normalize()) > 0.99999);
                }
            }
            assert!(signed > 0.);
            start = end;
        }

        // Read the negative-X silhouette in mm, rounded to the nearest micron.
        let mm = |v: f32| (f64::from(v) * 1e6).round() / 1000.;
        let (bowl, bars) = points.split_at(192 * 3);
        let [top, bottom, outer] = bars[..108].as_chunks::<36>().0 else {
            unreachable!()
        };
        let lo = bottom
            .iter()
            .map(|p| mm(p.y))
            .fold(f64::NEG_INFINITY, f64::max);
        let hi = top.iter().map(|p| mm(p.y)).fold(f64::INFINITY, f64::min);
        assert_eq!((lo, hi), (21., 40.));
        let radius = |y| {
            bowl.iter()
                .filter(|p| mm(p.y) == y)
                .map(|p| mm(-p.x))
                .fold(0., f64::max)
        };
        let lerp = |a: f64, b: f64, t: f64| a + (b - a) * t;
        let r_lo = lerp(radius(8.), radius(28.), (lo - 8.) / 20.);
        let r_hi = lerp(radius(28.), radius(56.), (hi - 28.) / 28.);
        let bowl_area =
            ((r_lo + radius(28.)) * (28. - lo) + (radius(28.) + r_hi) * (hi - 28.)) / 2.;
        let inner = |y| {
            outer
                .iter()
                .filter(|p| mm(p.y) == y)
                .map(|p| mm(-p.x))
                .fold(f64::INFINITY, f64::min)
        };
        assert!(inner(16.) < inner(46.));
        for p in outer {
            assert!([16., 46.].contains(&mm(p.y)));
            assert!(mm(-p.x) == 63. || mm(-p.x) == inner(mm(p.y)));
            assert_eq!(mm(p.z.abs()), 3.5);
        }
        assert_eq!(outer.iter().map(|p| mm(-p.x)).fold(0., f64::max), 63.);
        // Verify both horizontal bars bridge the bowl and outer handle without
        // protruding past the outer grip before integrating the enclosed opening.
        let span_x = |bar: &[Vec3]| {
            bar.iter()
                .map(|p| mm(-p.x))
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| {
                    (a.min(x), b.max(x))
                })
        };
        let (bottom_in, bottom_out) = span_x(bottom);
        let (top_in, top_out) = span_x(top);
        let inner_lo = lerp(inner(16.), inner(46.), (lo - 16.) / 30.);
        let inner_hi = lerp(inner(16.), inner(46.), (hi - 16.) / 30.);
        assert!(bottom_in < r_lo && bottom_out > inner_lo && bottom_out <= 63.);
        assert!(top_in < r_hi && top_out > inner_hi && top_out <= 63.);
        // Integrate the linear inner edge at the aperture midpoint. The old
        // rectangular bar was centred at 60 mm with a 3 mm half-width.
        let mid = lerp(inner(16.), inner(46.), ((lo + hi) / 2. - 16.) / 30.);
        let before = 57. * (hi - lo) - bowl_area;
        let after = mid * (hi - lo) - bowl_area;
        assert!((before - 398.15).abs() < 1e-9 && (after - 239.69).abs() < 1e-9);
        assert!(((1. - after / before) * 100. - 39.799070702).abs() < 1e-9);
    }

    #[test]
    fn the_cup_base_rests_on_the_saucer_well_within_0_1_mm() {
        let points = |model: fn(&mut Kit)| {
            let mut kit = Kit::default();
            model(&mut kit);
            vectors(&kit.0[0].mesh, Mesh::ATTRIBUTE_POSITION)
        };
        let (dish, bowl) = (points(saucer), points(cup));
        let foot = bowl.iter().fold(f32::MAX, |low, p| low.min(p.y));
        // The flat of the well, on the saucer's axis.
        let well = dish
            .iter()
            .filter(|p| p.xz().length() < 1e-6)
            .fold(f32::MIN, |high, p| high.max(p.y));
        let gap = |[dish_at, cup_at]: [Transform; 2]| {
            (cup_at.transform_point(Vec3::Y * foot).y - dish_at.transform_point(Vec3::Y * well).y)
                .abs()
        };
        let mut tea = started();
        // The whole entrance, on every size of rig and facing.
        for _ in 0..=(SETTLE_S / DT_S) as usize + 1 {
            for scale in [0.6, 1., 1.4] {
                for yaw in [0., 1.3, -2.9] {
                    let wares = held_wares(
                        Quat::from_rotation_y(yaw),
                        scale * tea.weight(),
                        Vec3::new(2., 1.1, -3.),
                        [Vec3::new(1.8, 1.16, -3.); 2],
                        &tea,
                    );
                    assert!(gap(wares) <= 1e-4, "{scale} {yaw}: {} m", gap(wares));
                }
            }
            tea.step(DT_S);
        }
        assert_eq!(tea.weight(), 1.);
        // The two settings on the table.
        assert!((SEAT_M + foot - well).abs() <= 1e-4);
    }

    #[test]
    fn tea_things_are_closed_and_hold_their_dimensions() {
        let parts = table();
        assert_eq!(parts.len(), 2);
        let mut high = 0_f32;
        for part in &parts {
            assert!(volume(&part.mesh).unwrap() > 0., "{}", part.name);
            for p in vectors(&part.mesh, Mesh::ATTRIBUTE_POSITION) {
                assert!(
                    p.is_finite() && p.xz().length() <= TABLE_RADIUS_M + 1e-4,
                    "{p}"
                );
                high = high.max(p.y);
            }
        }
        assert!((0.85..0.9).contains(&high), "{high}");
        let steam = puff();
        let points = vectors(&steam, Mesh::ATTRIBUTE_POSITION);
        for index in steam.indices().unwrap().iter() {
            assert!(points[index].length() <= 1.001);
        }
    }

    #[test]
    fn case_lid_mats_seat_both_settings_in_the_existing_batches() {
        const MAT_VERTICES: usize = 12 * 3;
        // Triangles before the mats. Iron holds the post and two sheets, and
        // plaster the cloth, the teapot and two settings.
        const IRON_BEFORE: usize = 108 + 2 * 112;
        const PLASTER_BEFORE: usize = 112 + 528 + 2 * (160 + 356);
        const WARES_VERTICES: usize = (160 + 356) * 3;
        let parts = table();
        assert_eq!(parts.len(), 2);
        let find = |finish| parts.iter().find(|part| part.finish == finish).unwrap();
        let (iron, plaster) = (find(Finish::Iron), find(Finish::Plaster));
        let iron_points = vectors(&iron.mesh, Mesh::ATTRIBUTE_POSITION);
        let plaster_points = vectors(&plaster.mesh, Mesh::ATTRIBUTE_POSITION);
        assert_eq!(iron_points.len(), (IRON_BEFORE + 24) * 3);
        assert_eq!(plaster_points.len(), PLASTER_BEFORE * 3);

        // Only the tail of the iron batch is new. Everything else in it is
        // below the cloth, which is what the mats rest on.
        let (stand, mats) = iron_points.split_at(IRON_BEFORE * 3);
        assert!(stand.iter().all(|p| p.y < TABLE_TOP_M));
        let normals = vectors(&iron.mesh, Mesh::ATTRIBUTE_NORMAL);
        let Some(bevy::mesh::VertexAttributeValues::Float32x4(colors)) =
            iron.mesh.attribute(Mesh::ATTRIBUTE_COLOR)
        else {
            panic!("painted vertices")
        };
        let (_, wares) = plaster_points.split_at(plaster_points.len() - 2 * WARES_VERTICES);
        let pot = &plaster_points[112 * 3..plaster_points.len() - 2 * WARES_VERTICES];
        let held = |model: fn(&mut Kit)| {
            let mut kit = Kit::default();
            model(&mut kit);
            vectors(&kit.0[0].mesh, Mesh::ATTRIBUTE_POSITION)
        };
        let (dish, bowl) = (held(saucer), held(cup));
        assert_eq!(dish.len() + bowl.len(), WARES_VERTICES);

        let cloth = TABLE_RADIUS_M - 0.035;
        let mut boards = vec![];
        for (slot, (at, yaw)) in SETTINGS.into_iter().enumerate() {
            let centre = Vec3::new(at[0], TABLE_TOP_M, at[1]);
            let turn = Quat::from_rotation_y(yaw);
            let first = slot * MAT_VERTICES;
            let board = &mats[first..first + MAT_VERTICES];
            let local = |p: Vec3| turn.inverse() * (p - centre);
            // 75 mm each way, flat on the cloth and wholly over it.
            for &p in board {
                let q = local(p);
                assert!((q.x.abs() - MAT_SIDE_M / 2.).abs() < 1e-5, "{q}");
                assert!((q.z.abs() - MAT_SIDE_M / 2.).abs() < 1e-5, "{q}");
                assert!(q.y.abs() < 1e-5 || (q.y - MAT_THICK_M).abs() < 1e-5, "{q}");
                assert!(p.xz().length() < 0.334 && 0.334 < cloth, "{p}");
            }
            // One closed shell, with one pale end turned to the rim.
            let mut signed = 0.;
            let mut pale = 0;
            let skip = stand.len() + first;
            for i in (0..MAT_VERTICES).step_by(3) {
                let [a, b, c] = [0, 1, 2].map(|k| local(board[i + k]));
                let face = (b - a).cross(c - a);
                signed += a.dot(face) / 6.;
                let normal = normals[skip + i];
                assert!((turn * face.normalize()).dot(normal) > 0.9999);
                let end = colors[skip + i] != colors[skip + 6];
                assert_eq!(end, face.normalize().x < -0.5);
                if end {
                    pale += 1;
                    assert!(normal.xz().dot(centre.xz()) > 0.);
                }
            }
            assert_eq!(pale, 2);
            let solid = MAT_SIDE_M * MAT_SIDE_M * MAT_THICK_M;
            assert!((signed - solid).abs() < solid * 1e-3, "{signed}");

            // The saucer and cup are the held models, moved up by one mat.
            let (plate, cup_at) =
                wares[slot * WARES_VERTICES..(slot + 1) * WARES_VERTICES].split_at(dish.len());
            for (shown, model, lift) in [(plate, &dish, 0.), (cup_at, &bowl, SEAT_M)] {
                let seat = centre + Vec3::Y * (MAT_THICK_M + lift);
                for (p, q) in shown.iter().zip(model) {
                    assert!(p.distance(seat + turn * *q) < 1e-5, "{p}");
                }
            }
            // No daylight under the foot, and at least 6.9 mm of board around
            // the 68 mm saucer.
            let foot = plate.iter().fold(f32::MAX, |low, p| low.min(p.y));
            let board_top = board.iter().fold(f32::MIN, |high, p| high.max(p.y));
            assert!((foot - board_top).abs() < 1e-5);
            for &p in plate {
                let q = local(p).xz().abs();
                assert!(MAT_SIDE_M / 2. - q.max_element() > 0.0069, "{q}");
            }
            boards.push(board);
        }

        // A side of each board separates it from the pot and the other board,
        // so their hulls cannot meet.
        for (slot, (at, yaw)) in SETTINGS.into_iter().enumerate() {
            let turn = Quat::from_rotation_y(yaw);
            for other in [pot, boards[1 - slot]] {
                let gap = [Vec3::X, Vec3::NEG_X, Vec3::Z, Vec3::NEG_Z]
                    .map(|axis| {
                        let axis = turn * axis;
                        let side = axis.dot(Vec3::new(at[0], 0., at[1])) + MAT_SIDE_M / 2.;
                        other.iter().fold(f32::MAX, |low, p| low.min(axis.dot(*p))) - side
                    })
                    .into_iter()
                    .fold(f32::MIN, f32::max);
                assert!(gap > 0.01, "{slot}: {gap} m");
            }
        }
    }

    #[test]
    fn the_table_blocks_no_route_and_touches_no_prop() {
        let mut placed = 0;
        for (seed, x, z) in [(42, 0, 0), (42, 1, 0), (42, 0, 1), (7, 0, 0), (99, 0, 0)] {
            let id = elnath_core::RegionId { seed, x, z };
            let bundle = elnath_worldgen::generate(id).unwrap();
            let region = bundle.region.clone();
            let valley = Valley::new(&region);
            let sim = Simulation::new(&bundle, 1).unwrap();
            let centre = Vec3::from_array(sim.plaza().metres()).xz();
            let Some(at) = site(&valley, centre, None) else {
                assert_ne!(id, crate::REGION);
                continue;
            };
            // The dummy may stand anywhere behind the camera. Straight behind
            // is 0.43 m from here where no house blocks it.
            for (off, stays) in [(0.43, false), (1.99, false), (2.01, true)] {
                let dummy = at.xz() - Vec2::X * off;
                let found = site(&valley, centre, Some(dummy));
                assert_eq!(found, stays.then_some(at), "{id:?} {off}");
            }
            placed += 1;
            let gap = |p: Vec2| p.distance(at.xz()) - TABLE_RADIUS_M;
            for road in region
                .settlement
                .roads
                .iter()
                .chain(&region.settlement.plaza)
            {
                let half = Vec2::from(road.size_xz_mm.map(|mm| mm as f32 / 2000.));
                let from = (at.xz() - Vec3::from_array(road.centre.metres()).xz()).abs() - half;
                assert!(from.max_element() > TABLE_RADIUS_M, "{id:?} {road:?}");
            }
            for slot in 0..sim.residents().len() {
                for place in [sim.doorstep(slot), sim.bench(slot), sim.plot(slot)] {
                    let [x, z] = place.unwrap();
                    let place = Vec2::new(x as f32, z as f32) / 1000.;
                    assert!(gap(place) > 0.6, "{id:?} {slot} {}", gap(place));
                }
            }
            for prop in crate::street::dress(&valley, &region) {
                assert!(gap(prop.at.xz()) > 0.3, "{id:?} {prop:?}");
            }
            for plant in crate::garden::verge(&valley, &region) {
                let room = if plant.tree { 0.8 } else { 0.2 };
                assert!(gap(plant.at.xz()) > room, "{id:?} {}", gap(plant.at.xz()));
            }
            for tree in crate::garden::tree_sites(&region) {
                assert!(gap(tree.at.xz()) > 0.8, "{id:?} {}", gap(tree.at.xz()));
            }
        }
        assert!(placed > 0);
        println!("{placed} regions have a table");
    }
}
