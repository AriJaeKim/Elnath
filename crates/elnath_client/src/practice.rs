//! A solo practice dummy. The bout lives in this client only: strikes are not
//! region intents, so saves, the journal and replay digests never contain them.
use crate::facade::{CURTAINS, Finish, Kit, Part, TRIM, WOOD, batch, cuboid, lathe};
use crate::{
    Player, RegionVisual, Valley, dialogue::Speech, dialogue::tr, hud, live, live::RegionJournal,
    paint::Paint, sound::Cue, tea::TeaBreak,
};
use bevy::{input::InputSystems, prelude::*};
use elnath_sim::action_fsm::{
    ACTIVE_TICKS, ActionEvent, ActionFsm, ActionPhase, ActionState, DODGE_TOTAL_TICKS,
    STARTUP_TICKS, StrikePhase,
};
use elnath_sim::{
    CAPSULE_HALF_SEGMENT_MM, CAPSULE_RADIUS_MM, DUMMY_HEALTH, PositionMm, PracticeDummy, RegionId,
    STRIKE_RECOVERY_TICKS, Strike, StrikeOutcome, StrikeWeight,
};
use std::f32::consts::{FRAC_PI_2, PI};

/// A dummy at zero health lies down, then stands up with full health.
const DOWN_TICKS: u16 = 120;
const FALL_TICKS: u16 = 18;
const FALL_RAD: f32 = 1.4;
// The first backward lean of a flinch, for each tick the flinch lasts.
const LEAN_RAD_PER_TICK: f32 = 0.016;
/// The readout stays up this long after the last input or landed strike.
const READOUT_TICKS: u16 = 300;
/// It also shows, with the keys, within this range.
const NEAR_M: f32 = 4.;

// Arm lift in radians from hanging: at contact and after a miss.
const CONTACT_RAD: f32 = 1.4;
const FOLLOW_RAD: f32 = 0.85;
const WIND_UP_TICKS: f32 = 4.;
/// The traveler walks when the feet cover more ground than this in one tick.
const WALK_M_PER_TICK: f32 = 0.001;

// The spawn camera looks along -Z from yaw 0.39 and every capture camera at
// spawn stands within 5 m of the traveler. Stand further behind them all.
const BEHIND_RAD: f32 = 0.39;
const NEAREST_M: f32 = 6.5;
/// Open ground to every house, prop and resident.
const GAP_M: f32 = 1.5;
/// Largest ground step across the dummy's base.
const LEVEL_M: f32 = 0.12;

const STRAW: u32 = 0xe0b667;
const HINGE_M: f32 = 0.16;

#[derive(Resource, Default)]
struct Input {
    strike: Option<StrikeWeight>,
    guard: bool,
}

/// How far a strike owns the right arm, and the arm's lift in radians.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Blow {
    pub weight: f32,
    pub lift: f32,
}

/// Where the attacker stands and looks on one tick.
struct Attacker {
    at: PositionMm,
    facing: Vec3,
    sight: bool,
    busy: bool,
    moving: bool,
    /// Ticks since the region started a dodge, while it lasts.
    dodge_ticks: Option<u8>,
    tea: bool,
}

#[derive(Resource)]
pub(crate) struct Bout {
    region: RegionId,
    pub(crate) centre: PositionMm,
    /// Which way the dummy looks, and so guards.
    front: Vec3,
    dummy: PracticeDummy,
    guard: bool,
    /// What the attacker is doing.
    action: ActionFsm,
    /// What the dummy is doing. `dummy` supplies the tick counts.
    dummy_action: ActionFsm,
    /// The arm where the last strike left it. It falls over `settle_ticks`,
    /// even when a dodge has cut the recovery short.
    arm: Blow,
    settle_ticks: u8,
    queued: Option<StrikeWeight>,
    last: Option<StrikeOutcome>,
    /// Away from the attacker who last landed a strike.
    push: Vec3,
    flinch_ticks: u8,
    down_ticks: u16,
    idle_ticks: u16,
    near: bool,
}

pub(crate) fn permille(facing: Vec3) -> [i16; 2] {
    let facing = facing.xz().normalize_or(Vec2::Y) * 1000.;
    [facing.x.round() as i16, facing.y.round() as i16]
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

impl Bout {
    fn new(region: RegionId, ground: Vec3, front: Vec3) -> Self {
        let mut centre = (ground * 1000.).round().as_ivec3().to_array();
        centre[1] += (CAPSULE_HALF_SEGMENT_MM + CAPSULE_RADIUS_MM) as i32;
        let centre = PositionMm(centre);
        Self {
            region,
            centre,
            front,
            dummy: PracticeDummy::new(centre),
            guard: false,
            action: ActionFsm::default(),
            dummy_action: ActionFsm::default(),
            arm: Blow::default(),
            settle_ticks: 0,
            queued: None,
            last: None,
            push: -front,
            flinch_ticks: 0,
            down_ticks: 0,
            idle_ticks: READOUT_TICKS,
            near: false,
        }
    }

    fn set_guard(&mut self, guard: bool) {
        // Refused only without a facing, and `permille` always gives one.
        let facing = guard.then(|| permille(self.front));
        if self.dummy.set_guard(facing).is_ok() {
            self.guard = guard;
            self.dummy_action.apply(ActionEvent::Guard(guard));
        }
    }

    fn tick(&mut self, input: Input, attacker: &Attacker) -> Option<Cue> {
        self.idle_ticks = self.idle_ticks.saturating_add(1);
        self.dummy.step();
        self.dummy_action.apply(ActionEvent::Tick);
        if self.dummy.health() == 0 {
            self.down_ticks += 1;
            if self.down_ticks > DOWN_TICKS {
                self.down_ticks = 0;
                self.dummy = PracticeDummy::new(self.centre);
                self.dummy_action = ActionFsm::default();
                self.set_guard(self.guard);
            }
        }
        if input.guard {
            self.set_guard(!self.guard);
            self.idle_ticks = 0;
        }
        self.queued = input.strike.or(self.queued).filter(|_| !attacker.busy);
        let away = self.centre.metres();
        let away = Vec3::from_array(away) - Vec3::from_array(attacker.at.metres());
        self.near = away.length() < NEAR_M;
        if self.action.phase() != ActionPhase::Frozen {
            self.settle_ticks = self.settle_ticks.saturating_sub(1);
        }
        self.action.apply(ActionEvent::Tick);
        self.action.apply(ActionEvent::Move(attacker.moving));
        self.action.apply(ActionEvent::Tea(attacker.tea));
        if let Some(tick) = attacker.dodge_ticks {
            // Refused until the strike reaches its recovery, then it cancels.
            self.action.apply(ActionEvent::Dodge {
                tick,
                duration: DODGE_TOTAL_TICKS,
            });
        }
        // The next swing waits for the arm, so a dodge cannot speed strikes up.
        if self.settle_ticks == 0
            && let Some(weight) = self.queued
            && self.action.apply(ActionEvent::Strike(weight))
        {
            self.queued = None;
            self.idle_ticks = 0;
            return None;
        }
        let ActionState::Strike {
            kind: weight,
            phase: StrikePhase::Active,
            tick,
        } = self.action.state()
        else {
            return None;
        };
        // One contact check on each active tick until one lands.
        let strike = Strike::practice(weight, permille(attacker.facing));
        let outcome = if attacker.sight && self.dummy.health() > 0 {
            // Only positions past the integer range are refused. Nothing lands.
            self.dummy
                .take(attacker.at, &strike)
                .unwrap_or(StrikeOutcome::Missed)
        } else {
            StrikeOutcome::Missed
        };
        let cue = match (outcome, weight) {
            (StrikeOutcome::Hit { .. }, StrikeWeight::Light) => Some(Cue::LightStrike),
            (StrikeOutcome::Hit { .. }, StrikeWeight::Heavy) => Some(Cue::HeavyStrike),
            (StrikeOutcome::Blocked { .. }, _) => Some(Cue::Guard),
            (StrikeOutcome::Missed | StrikeOutcome::Evaded, _) => None,
        };
        if cue.is_some() {
            self.push = away.with_y(0.).normalize_or(-self.front);
            let reaction = self.dummy.reaction();
            self.flinch_ticks = reaction.motion_ticks();
            self.dummy_action.apply(ActionEvent::Struck {
                hitstop_ticks: reaction.hitstop_ticks(),
                flinch_ticks: reaction.motion_ticks(),
            });
        } else if tick + 1 < ACTIVE_TICKS {
            return None;
        }
        self.last = Some(outcome);
        self.idle_ticks = 0;
        self.arm = self.blow();
        self.settle_ticks = STRIKE_RECOVERY_TICKS;
        if cue.is_some() {
            // After a miss the machine recovers by itself on the next tick.
            self.action.apply(ActionEvent::Landed {
                hitstop_ticks: outcome.hitstop_ticks(),
            });
        }
        cue
    }

    /// The attacker's arm. Exactly zero outside a strike.
    pub(crate) fn blow(&self) -> Blow {
        let (weight, tick) = match self.action.state() {
            ActionState::Strike {
                kind,
                phase: StrikePhase::Windup,
                tick,
            } => (kind, tick),
            ActionState::Strike {
                kind,
                phase: StrikePhase::Active,
                tick,
            } => (kind, STARTUP_TICKS + tick),
            _ => {
                let left = f32::from(self.settle_ticks) / f32::from(STRIKE_RECOVERY_TICKS);
                return Blow {
                    weight: self.arm.weight * smooth(left),
                    lift: self.arm.lift * smooth(left),
                };
            }
        };
        let raised = match weight {
            StrikeWeight::Light => 2.2,
            StrikeWeight::Heavy => 2.7,
        };
        let (tick, startup) = (f32::from(tick), f32::from(STARTUP_TICKS));
        let up = smooth(tick / WIND_UP_TICKS);
        let lift = if tick <= WIND_UP_TICKS {
            raised * up
        } else if tick <= startup {
            let down = (tick - WIND_UP_TICKS) / (startup - WIND_UP_TICKS);
            raised + (CONTACT_RAD - raised) * down
        } else {
            let through = (tick - startup) / f32::from(ACTIVE_TICKS - 1);
            CONTACT_RAD + (FOLLOW_RAD - CONTACT_RAD) * through
        };
        Blow { weight: up, lift }
    }

    /// Backward lean in radians. It snaps out on contact, holds through the
    /// hitstop and rocks back to rest over the flinch.
    fn lean(&self) -> f32 {
        let left = f32::from(self.dummy_action.flinch_ticks());
        let flinch = if left > 0. {
            let total = f32::from(self.flinch_ticks);
            LEAN_RAD_PER_TICK * left * (1.5 * PI * (1. - left / total)).cos()
        } else {
            0.
        };
        let fallen = self.down_ticks.min(DOWN_TICKS - self.down_ticks);
        flinch + FALL_RAD * smooth(f32::from(fallen) / f32::from(FALL_TICKS))
    }

    fn readout(&self, speech: &Speech) -> Option<[String; 3]> {
        if !self.near && self.idle_ticks >= READOUT_TICKS {
            return None;
        }
        let health = tr!(
            speech,
            "dummy",
            health = self.dummy.health(),
            max = DUMMY_HEALTH
        );
        let last = if self.dummy.health() == 0 {
            speech.label("dummy-down")
        } else {
            match self.last {
                None if self.guard => speech.label("dummy-guard"),
                None => speech.label("dummy-open"),
                Some(StrikeOutcome::Hit { damage, .. }) => {
                    tr!(speech, "strike-hit", damage = damage)
                }
                Some(StrikeOutcome::Blocked { damage, .. }) => {
                    tr!(speech, "strike-guarded", damage = damage)
                }
                Some(StrikeOutcome::Missed) => speech.label("strike-missed"),
                Some(StrikeOutcome::Evaded) => speech.label("strike-evaded"),
            }
        };
        let keys = if self.guard {
            "dummy-keys-guard"
        } else {
            "dummy-keys-open"
        };
        Some([health, last, speech.label(keys)])
    }
}

/// Solo sessions only. The staged QA suites move their cameras all around the
/// traveler, so they run without a dummy.
pub(crate) fn register(app: &mut App) {
    if crate::qa::staged(app.world()) {
        return;
    }
    app.init_resource::<Input>()
        .add_systems(PreUpdate, sample.after(InputSystems))
        .add_systems(Startup, (stage.after(crate::stream), board))
        .add_systems(
            FixedUpdate,
            (stage, fight)
                .chain()
                .after(crate::stream)
                .before(crate::secondary::solo),
        )
        .add_systems(Update, (present, refresh));
}

fn sample(
    keys: Res<ButtonInput<KeyCode>>,
    studio: Res<crate::customizer::Studio>,
    mut input: ResMut<Input>,
) {
    use KeyCode::*;
    // J edits a row while the customizer is open. K toggles it later in Update.
    if studio.open || keys.just_pressed(KeyK) {
        return;
    }
    if keys.just_pressed(KeyJ) {
        input.strike = Some(StrikeWeight::Light);
    }
    if keys.just_pressed(KeyN) {
        input.strike = Some(StrikeWeight::Heavy);
    }
    // Two edges between ticks cancel out.
    input.guard ^= keys.just_pressed(KeyH);
}

/// Level open ground behind the spawn camera, in sight of the plaza centre.
fn site(
    valley: &Valley,
    hub: Vec2,
    taken: &[Vec2],
    sees: impl Fn(Vec3, Vec3) -> bool,
) -> Option<Vec3> {
    let eye = Vec3::Y * (CAPSULE_HALF_SEGMENT_MM + CAPSULE_RADIUS_MM) as f32 / 1000.;
    (0..8)
        .flat_map(|ring| {
            // 0, 8, -8, 16 ... degrees off straight behind the camera.
            (0..11).map(move |i: i32| (ring, (i + 1) / 2 * if i % 2 == 0 { -8 } else { 8 }))
        })
        .map(|(ring, degrees)| {
            let yaw = BEHIND_RAD + (degrees as f32).to_radians();
            hub + Vec2::new(yaw.sin(), yaw.cos()) * (NEAREST_M + 0.5 * ring as f32)
        })
        .find(|&at| {
            let foot = valley.point(at);
            [Vec2::X, Vec2::NEG_X, Vec2::Y, Vec2::NEG_Y]
                .iter()
                .all(|&side| {
                    valley.clear(at + side * GAP_M)
                        && (valley.point(at + side * 0.45).y - foot.y).abs() < LEVEL_M
                })
                && taken.iter().all(|other| other.distance(at) > GAP_M)
                && sees(valley.point(hub) + eye, foot + eye)
        })
        .map(|at| valley.point(at))
}

/// One dummy for each region the traveler enters.
fn stage(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<Paint>>,
    valley: Res<Valley>,
    journal: Res<RegionJournal>,
    bout: Option<Res<Bout>>,
    furnished: Query<&Transform, With<RegionVisual>>,
) {
    if !valley.is_changed() || bout.is_some_and(|bout| bout.region == valley.id) {
        return;
    }
    let sim = journal.sim();
    let taken: Vec<_> = furnished.iter().map(|at| at.translation.xz()).collect();
    let mm = |at: Vec3| PositionMm((at * 1000.).round().as_ivec3().to_array());
    let hub = Vec3::from_array(sim.stall().metres()).xz();
    let Some(ground) = site(&valley, hub, &taken, |from, to| {
        sim.has_line_of_sight(mm(from), mm(to))
    }) else {
        // A crowded plaza goes without one.
        commands.remove_resource::<Bout>();
        return;
    };
    let front = (hub - ground.xz()).normalize_or(Vec2::Y);
    let front = Vec3::new(front.x, 0., front.y);
    let paint = materials.add(Paint::TIMBER);
    let mut piece = |parts: Kit| {
        // Each piece has one finish. The tests notice a dummy that does not.
        let [Part { mesh, .. }] = <[Part; 1]>::try_from(batch(parts.0.iter())).ok()?;
        Some((Mesh3d(meshes.add(mesh)), MeshMaterial3d(paint.clone())))
    };
    let (Some(base), Some(body), Some(guard)) = (piece(stand()), piece(figure()), piece(shield()))
    else {
        commands.remove_resource::<Bout>();
        return;
    };
    let facing = Quat::from_rotation_arc(Vec3::Z, front);
    commands.spawn((
        RegionVisual,
        Name::new("Practice dummy base"),
        base,
        Transform::from_translation(ground).with_rotation(facing),
    ));
    commands
        .spawn((
            RegionVisual,
            Figure(facing),
            Name::new("Practice dummy"),
            body,
            Transform::from_translation(ground + Vec3::Y * HINGE_M).with_rotation(facing),
        ))
        .with_child((Shield, Name::new("Practice dummy shield"), guard, LOWERED));
    commands.insert_resource(Bout::new(valley.id, ground, front));
}

fn fight(
    journal: Res<RegionJournal>,
    mut input: ResMut<Input>,
    bout: Option<ResMut<Bout>>,
    tea: Option<Res<TeaBreak>>,
    player: Single<(&live::Motion, &Transform), With<Player>>,
    mut sounds: MessageWriter<Cue>,
) {
    let input = std::mem::take(&mut *input);
    let Some(mut bout) = bout else { return };
    let sim = journal.sim();
    let Some(at) = sim.actor(0) else { return };
    let (motion, transform) = *player;
    let dodge = sim.dodge(0);
    let attacker = Attacker {
        at,
        facing: motion.facing.unwrap_or(transform.rotation) * Vec3::Z,
        sight: sim.has_line_of_sight(at, bout.centre),
        // Work and dodges own the arms.
        busy: sim.task(0).is_some() || dodge.is_some(),
        moving: (motion.current - motion.previous).xz().length() > WALK_M_PER_TICK,
        dodge_ticks: dodge.map(|dodge| DODGE_TOTAL_TICKS.saturating_sub(dodge.remaining_ticks())),
        tea: tea.is_some_and(|tea| *tea != TeaBreak::default()),
    };
    if let Some(cue) = bout.tick(input, &attacker) {
        sounds.write(cue);
    }
}

/// The part above the hinge, with the way it faces at rest.
#[derive(Component)]
struct Figure(Quat);
#[derive(Component)]
struct Shield;

const LOWERED: Transform = Transform {
    translation: Vec3::new(0.47, 0.62, 0.06),
    rotation: Quat::from_xyzw(
        0.,
        std::f32::consts::FRAC_1_SQRT_2,
        0.,
        std::f32::consts::FRAC_1_SQRT_2,
    ),
    scale: Vec3::ONE,
};
const RAISED: Transform = Transform::from_xyz(0., 1.02, 0.4);

fn present(
    time: Res<Time>,
    bout: Option<Res<Bout>>,
    mut figure: Single<(&Figure, &mut Transform), Without<Shield>>,
    mut shield: Single<&mut Transform, With<Shield>>,
    mut raised: Local<f32>,
) {
    let Some(bout) = bout else { return };
    let (Figure(rest), body) = &mut *figure;
    let pose = Quat::from_axis_angle(Vec3::Y.cross(bout.push), bout.lean()) * *rest;
    if body.rotation != pose {
        body.rotation = pose;
    }
    let target = f32::from(bout.guard);
    if *raised != target {
        // The shield swaps sides in an eighth of a second.
        let step = time.delta_secs() * 8.;
        *raised += (target - *raised).clamp(-step, step);
        let t = smooth(*raised);
        shield.translation = LOWERED.translation.lerp(RAISED.translation, t);
        shield.rotation = LOWERED.rotation.slerp(RAISED.rotation, t);
    }
}

#[derive(Component)]
struct Board;
#[derive(Component)]
struct Row(usize);

fn board(mut commands: Commands) {
    // Clear of the traveler, left of the pack.
    commands
        .spawn((
            Board,
            hud::panel(292, 80, 113, Val::Auto, px(650), hud::AQUA),
            Visibility::Hidden,
        ))
        .with_children(|p| {
            for (i, (size, color, y)) in [
                (15., hud::LIME, 7),
                (15., Color::WHITE, 29),
                (13., hud::AQUA, 54),
            ]
            .into_iter()
            .enumerate()
            {
                p.spawn((hud::row("", size, color, [12, y], 262), Row(i)));
            }
        });
}

fn refresh(
    bout: Option<Res<Bout>>,
    speech: Res<Speech>,
    mut board: Single<&mut Visibility, With<Board>>,
    mut rows: Query<(&Row, &mut Text)>,
) {
    let lines = bout.and_then(|bout| bout.readout(&speech));
    board.set_if_neq(if lines.is_some() {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    });
    let lines = lines.unwrap_or_default();
    for (row, mut text) in &mut rows {
        if text.0 != lines[row.0] {
            text.0.clone_from(&lines[row.0]);
        }
    }
}

fn stand() -> Kit {
    let mut kit = Kit::default();
    for (name, size) in [
        ("sole", Vec3::new(0.86, 0.2, 0.16)),
        ("cross sole", Vec3::new(0.16, 0.2, 0.86)),
    ] {
        // The feet run below ground so a slope never opens a gap.
        kit.block(name, Finish::Timber, WOOD, Vec3::Y * 0.02, size);
    }
    kit.shape("socket", Finish::Timber, |brush| {
        let socket = [(0., 0.1), (0.13, 0.1), (0.11, 0.2), (0., 0.2)];
        lathe(brush, &socket, Vec3::ZERO, WOOD);
    });
    kit
}

/// Metres above the hinge, facing +Z. The top matches the 1.7 m capsule.
fn figure() -> Kit {
    let mut kit = Kit::default();
    let mut turned = |name, profile: &[(f32, f32)], rgb| {
        kit.shape(name, Finish::Timber, |brush| {
            lathe(brush, profile, Vec3::ZERO, rgb);
        });
    };
    turned(
        "post",
        &[(0., 0.), (0.055, 0.), (0.055, 0.55), (0., 0.55)],
        WOOD,
    );
    turned(
        "body",
        &[
            (0., 0.5),
            (0.17, 0.52),
            (0.22, 0.7),
            (0.235, 0.98),
            (0.2, 1.14),
            (0.08, 1.2),
            (0., 1.2),
        ],
        STRAW,
    );
    for (name, y, radius) in [("hem band", 0.62, 0.215), ("chest band", 0.96, 0.25)] {
        turned(
            name,
            &[(0., y), (radius, y), (radius, y + 0.07), (0., y + 0.07)],
            CURTAINS[0],
        );
    }
    turned(
        "head",
        &[
            (0., 1.19),
            (0.07, 1.2),
            (0.135, 1.29),
            (0.135, 1.42),
            (0.07, 1.52),
            (0., 1.53),
        ],
        STRAW,
    );
    turned(
        "head band",
        &[(0., 1.35), (0.15, 1.35), (0.15, 1.4), (0., 1.4)],
        CURTAINS[1],
    );
    kit.shape("arms", Finish::Timber, |brush| {
        let across = Transform::from_xyz(0., 1.06, 0.);
        cuboid(brush, across, Vec3::new(1.05, 0.075, 0.075), WOOD);
        for x in [-0.4, 0.4] {
            let wrap = Transform::from_xyz(x, 1.06, 0.);
            cuboid(brush, wrap, Vec3::new(0.14, 0.115, 0.115), STRAW);
        }
    });
    // The mark shows which way the dummy guards.
    kit.shape("target", Finish::Timber, |brush| {
        let forward = Quat::from_rotation_x(FRAC_PI_2);
        for (half, z, rgb) in [(0.2, 0.215, TRIM), (0.11, 0.23, CURTAINS[0])] {
            let pose = Transform::from_xyz(0., 0.83, z).with_rotation(forward);
            cuboid(brush, pose, Vec3::new(half, 0.03, half), rgb);
        }
    });
    kit
}

/// Centred on the grip, facing +Z.
fn shield() -> Kit {
    let mut kit = Kit::default();
    let mut slab = |name, at, size, rgb| kit.block(name, Finish::Timber, rgb, at, size);
    slab("boards", Vec3::ZERO, Vec3::new(0.52, 0.66, 0.04), WOOD);
    for (name, y) in [("upper rim", 0.31), ("lower rim", -0.31)] {
        slab(name, Vec3::Y * y, Vec3::new(0.56, 0.06, 0.07), TRIM);
    }
    slab(
        "boss",
        Vec3::Z * 0.03,
        Vec3::new(0.16, 0.16, 0.06),
        CURTAINS[1],
    );
    kit
}

#[cfg(test)]
#[path = "practice_tests.rs"]
mod tests;
