//! A solo practice dummy. The bout lives in this client only: strikes are not
//! region intents, so saves, the journal and replay digests never contain them.
use crate::facade::{CURTAINS, Finish, Kit, Part, TRIM, WOOD, batch, cuboid, lathe};
use crate::{
    Player, RegionVisual, Valley, dialogue::Speech, dialogue::tr, hud, input::HotbarAction, live,
    live::RegionJournal, paint::Paint, sound::Cue, tea::TeaBreak,
};
use bevy::{ecs::change_detection::Tick, prelude::*};
use elnath_sim::action_fsm::{
    ACTIVE_TICKS, ActionEvent, ActionFsm, ActionPhase, ActionState, DODGE_TOTAL_TICKS,
    STARTUP_TICKS, StrikePhase, action_bits,
};
use elnath_sim::{
    CAPSULE_HALF_SEGMENT_MM, CAPSULE_RADIUS_MM, DUMMY_HEALTH, HEAVY_HITSTOP_TICKS, InputRing,
    PRIMITIVE_GUARD_STANCE, PRIMITIVE_HEAVY_STRIKE, PRIMITIVE_LIGHT_STRIKE, PositionMm,
    PracticeDummy, RegionId, RegionIntent, STRIKE_RECOVERY_TICKS, Strike, StrikeOutcome,
    StrikeWeight,
};
use std::f32::consts::{FRAC_PI_2, PI};
use std::fmt::Write as _;

/// A dummy at zero health lies down, then stands up with full health.
const DOWN_TICKS: u16 = 120;
const FALL_TICKS: u16 = 18;
const FALL_RAD: f32 = 1.4;
// The first backward lean of a flinch, for each tick the flinch lasts.
const LEAN_RAD_PER_TICK: f32 = 0.008;
/// The readout stays up this long after the last input or landed strike.
const READOUT_TICKS: u16 = 300;
/// Rows 1 through 4 hold swings, between health and key hints.
const CURRENT_ROW: usize = 4;
const PRIOR_SWINGS: usize = CURRENT_ROW - 1;
/// It also shows, with the keys, within this range.
const NEAR_M: f32 = 4.;

// Arm lift in radians from hanging: at contact and after a miss.
const CONTACT_RAD: f32 = 1.4;
const FOLLOW_RAD: f32 = 0.85;
const WIND_UP_TICKS: f32 = 8.;
/// How long a buffered swing waits. A press at any point of a strike outlasts
/// the rest of it, even when a dodge cuts in.
const BUFFER_TICKS: u32 = STARTUP_TICKS as u32
    + ACTIVE_TICKS as u32
    + HEAVY_HITSTOP_TICKS as u32
    + STRIKE_RECOVERY_TICKS as u32
    + DODGE_TOTAL_TICKS as u32;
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

/// Strike and guard presses, for the solo dummy and for real combat in solo
/// and connected play.
#[derive(Resource, Default)]
pub(crate) struct Input {
    strike: Option<StrikeWeight>,
    guard: bool,
}

impl Input {
    /// Add this frame's presses. A heavy strike wins over a light one.
    pub(crate) fn read(&mut self, keys: &ButtonInput<KeyCode>) {
        if keys.just_pressed(HotbarAction::LightStrike.key()) {
            self.strike = Some(StrikeWeight::Light);
        }
        if keys.just_pressed(HotbarAction::HeavyStrike.key()) {
            self.strike = Some(StrikeWeight::Heavy);
        }
        // Two edges between ticks cancel out.
        self.guard ^= keys.just_pressed(HotbarAction::ToggleShield.key());
    }

    /// The region intent for these presses. A strike wins over the guard.
    pub(crate) fn skill(&self, facing: Vec3) -> Option<RegionIntent> {
        let skill = match self.strike {
            Some(StrikeWeight::Light) => PRIMITIVE_LIGHT_STRIKE,
            Some(StrikeWeight::Heavy) => PRIMITIVE_HEAVY_STRIKE,
            None if self.guard => PRIMITIVE_GUARD_STANCE,
            None => return None,
        };
        Some(RegionIntent::UseSkill {
            skill,
            target: None,
            aim: permille(facing),
        })
    }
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
    /// Swings asked for before the arm was free, by `clock`.
    presses: InputRing<16>,
    clock: u32,
    // Right-aligned, oldest first. The current swing stays in last.
    prior: [Option<StrikeOutcome>; PRIOR_SWINGS],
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
            presses: InputRing::default(),
            clock: 0,
            prior: [None; PRIOR_SWINGS],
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
                self.prior = [None; PRIOR_SWINGS];
                self.last = None;
                self.set_guard(self.guard);
            }
        }
        if input.guard {
            self.set_guard(!self.guard);
            self.idle_ticks = 0;
        }
        self.clock = self.clock.wrapping_add(1);
        if attacker.busy {
            self.presses.clear();
        } else if let Some(weight) = input.strike {
            self.presses.push(self.clock, weight.action_bit());
        }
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
            && let legal = self.action.state().legal() & action_bits::STRIKES
            && let Some(press) = self.presses.take(self.clock, BUFFER_TICKS, legal)
            && let Some(weight) = StrikeWeight::from_action_bit(press)
            && self.action.apply(ActionEvent::Strike(weight))
        {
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
        self.prior.rotate_left(1);
        self.prior[PRIOR_SWINGS - 1] = self.last.replace(outcome);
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

    #[cfg(test)]
    fn readout(&self, speech: &Speech) -> Option<[String; 3]> {
        let key = self.readout_key()?;
        let health = tr!(speech, "dummy", health = key.health, max = DUMMY_HEALTH);
        let last = match key.last {
            LastLine::Down => speech.label("dummy-down"),
            LastLine::Guard => speech.label("dummy-guard"),
            LastLine::Open => speech.label("dummy-open"),
            LastLine::Hit(damage) => tr!(speech, "strike-hit", damage = damage),
            LastLine::Blocked(damage) => tr!(speech, "strike-guarded", damage = damage),
            LastLine::Missed => speech.label("strike-missed"),
            LastLine::Evaded => speech.label("strike-evaded"),
        };
        let keys = if key.guard {
            "dummy-keys-guard"
        } else {
            "dummy-keys-open"
        };
        Some([health, last, speech.label(keys)])
    }

    fn readout_key(&self) -> Option<ReadoutKey> {
        if !self.near && self.idle_ticks >= READOUT_TICKS {
            return None;
        }
        let health = self.dummy.health();
        let last = if health == 0 {
            LastLine::Down
        } else {
            match self.last {
                None if self.guard => LastLine::Guard,
                None => LastLine::Open,
                Some(outcome) => LastLine::from(outcome),
            }
        };
        Some(ReadoutKey {
            health,
            guard: self.guard,
            prior: self.prior.map(|entry| entry.map(LastLine::from)),
            last,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LastLine {
    Open,
    Guard,
    Down,
    Hit(u16),
    Blocked(u16),
    Missed,
    Evaded,
}

impl From<StrikeOutcome> for LastLine {
    fn from(outcome: StrikeOutcome) -> Self {
        match outcome {
            StrikeOutcome::Hit { damage, .. } => Self::Hit(damage),
            StrikeOutcome::Blocked { damage, .. } => Self::Blocked(damage),
            StrikeOutcome::Missed => Self::Missed,
            StrikeOutcome::Evaded => Self::Evaded,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ReadoutKey {
    health: u16,
    guard: bool,
    prior: [Option<LastLine>; PRIOR_SWINGS],
    last: LastLine,
}

/// Solo sessions only. The staged QA suites move their cameras all around the
/// traveler, so they run without a dummy.
pub(crate) fn register(app: &mut App) {
    if crate::qa::staged(app.world()) {
        return;
    }
    crate::shake::register(app);
    app.init_resource::<Input>()
        .add_systems(PreUpdate, sample.after(live::input_owner::resolve))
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
    owner: Res<live::input_owner::InputOwner>,
    mut input: ResMut<Input>,
    bout: Option<ResMut<Bout>>,
) {
    if !owner.gameplay() {
        *input = Input::default();
        // A fixed tick may already have buffered the next swing in the bout.
        // Leave the current swing and its recovery running.
        if let Some(mut bout) = bout
            && !bout.presses.is_empty()
        {
            bout.presses.clear();
        }
        return;
    }
    input.read(&keys);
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
    mut queued: ResMut<live::QueuedIntent>,
    bout: Option<ResMut<Bout>>,
    tea: Option<Res<TeaBreak>>,
    player: Single<(&live::Motion, &Transform), With<Player>>,
    mut sounds: MessageWriter<Cue>,
) {
    let input = std::mem::take(&mut *input);
    let sim = journal.sim();
    let Some(at) = sim.actor(0) else { return };
    let (motion, transform) = *player;
    let facing = motion.facing.unwrap_or(transform.rotation) * Vec3::Z;
    let bout_input = if sim.in_sanctuary([at.0[0], at.0[2]]) {
        input
    } else {
        if queued.0.is_none() {
            queued.0 = input.skill(facing);
        }
        Input::default()
    };
    let Some(mut bout) = bout else { return };
    let dodge = sim.dodge(0);
    let attacker = Attacker {
        at,
        facing,
        sight: sim.has_line_of_sight(at, bout.centre),
        // Work and dodges own the arms.
        busy: sim.task(0).is_some() || dodge.is_some(),
        moving: (motion.current - motion.previous).xz().length() > WALK_M_PER_TICK,
        dodge_ticks: dodge.map(|dodge| DODGE_TOTAL_TICKS.saturating_sub(dodge.remaining_ticks())),
        tea: tea.is_some_and(|tea| *tea != TeaBreak::default()),
    };
    if let Some(cue) = bout.tick(bout_input, &attacker) {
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

pub(crate) const BOARD_HEIGHT_PX: i32 = 118;
pub(crate) const BOARD_BOTTOM_PX: i32 = 75;
/// Top edge of the practice board at the 720 px layout height (527 px),
/// clearing the F1 help card (max y = 526), Focus/Forge panels (max y = 480),
/// and keeping its bottom edge (645 px) above the single-line toast (y = 660).
#[cfg(test)]
pub(crate) const BOARD_TOP_720_PX: f32 = (720 - BOARD_BOTTOM_PX - BOARD_HEIGHT_PX) as f32;

fn board(mut commands: Commands) {
    // Clear of the traveler, left of the pack, wide enough for 13 px key hints.
    commands
        .spawn((
            Board,
            hud::panel(
                324,
                BOARD_HEIGHT_PX,
                BOARD_BOTTOM_PX,
                Val::Auto,
                px(616),
                hud::AQUA,
            ),
            Visibility::Hidden,
        ))
        .with_children(|p| {
            for (i, (size, color, y)) in [
                (14., hud::LIME, 6),
                (13., Color::WHITE, 24),
                (13., Color::WHITE, 42),
                (13., Color::WHITE, 60),
                (14., Color::WHITE, 78),
                (13., hud::AQUA, 97),
            ]
            .into_iter()
            .enumerate()
            {
                p.spawn((hud::row("", size, color, [12, y], 296), Row(i)));
            }
        });
}

const READOUT_PLACEHOLDER: &str = "\u{001f}";

#[derive(Default)]
struct ReadoutCache {
    speech_tick: Option<Tick>,
    dummy_parts: Option<(String, String)>,
    hit_parts: Option<(String, String)>,
    guarded_parts: Option<(String, String)>,
    down: String,
    guard: String,
    open: String,
    missed: String,
    evaded: String,
    keys_guard: String,
    keys_open: String,
    last_key: Option<Option<ReadoutKey>>,
}

impl ReadoutCache {
    fn reload(&mut self, speech: &Speech, tick: Tick) {
        let split = |rendered: String| {
            rendered
                .split_once(READOUT_PLACEHOLDER)
                .map(|(pre, suf)| (pre.to_owned(), suf.to_owned()))
        };
        self.dummy_parts = split(tr!(
            speech,
            "dummy",
            health = READOUT_PLACEHOLDER,
            max = DUMMY_HEALTH
        ));
        self.hit_parts = split(tr!(speech, "strike-hit", damage = READOUT_PLACEHOLDER));
        self.guarded_parts = split(tr!(speech, "strike-guarded", damage = READOUT_PLACEHOLDER));
        self.down = speech.label("dummy-down");
        self.guard = speech.label("dummy-guard");
        self.open = speech.label("dummy-open");
        self.missed = speech.label("strike-missed");
        self.evaded = speech.label("strike-evaded");
        self.keys_guard = speech.label("dummy-keys-guard");
        self.keys_open = speech.label("dummy-keys-open");
        self.speech_tick = Some(tick);
    }

    fn row_capacity(&self, row: usize) -> usize {
        match row {
            0 => self
                .dummy_parts
                .as_ref()
                .map_or(32, |(pre, suf)| pre.len() + 5 + suf.len()),
            1..=CURRENT_ROW => {
                2 + [
                    self.down.len(),
                    self.guard.len(),
                    self.open.len(),
                    self.missed.len(),
                    self.evaded.len(),
                    self.hit_parts
                        .as_ref()
                        .map_or(16, |(pre, suf)| pre.len() + 5 + suf.len()),
                    self.guarded_parts
                        .as_ref()
                        .map_or(16, |(pre, suf)| pre.len() + 5 + suf.len()),
                ]
                .into_iter()
                .max()
                .unwrap_or(32)
            }
            _ => self.keys_guard.len().max(self.keys_open.len()),
        }
    }

    fn write_row(&self, speech: &Speech, row: usize, key: ReadoutKey, out: &mut String) {
        let cap = self.row_capacity(row);
        if out.capacity() < cap {
            out.reserve(cap - out.len());
        }
        out.clear();
        match row {
            0 => {
                if let Some((pre, suf)) = &self.dummy_parts {
                    let _ = write!(out, "{pre}{}{suf}", key.health);
                } else {
                    out.push_str(&tr!(
                        speech,
                        "dummy",
                        health = key.health,
                        max = DUMMY_HEALTH
                    ));
                }
            }
            1..=CURRENT_ROW => {
                let line = if row == CURRENT_ROW {
                    key.last
                } else if let Some(line) = key.prior[row - 1] {
                    line
                } else {
                    return;
                };
                if !matches!(line, LastLine::Open | LastLine::Guard) {
                    let position =
                        row - key.prior.iter().take_while(|entry| entry.is_none()).count();
                    let _ = write!(out, "{position} ");
                }
                match line {
                    LastLine::Down => out.push_str(&self.down),
                    LastLine::Guard => out.push_str(&self.guard),
                    LastLine::Open => out.push_str(&self.open),
                    LastLine::Missed => out.push_str(&self.missed),
                    LastLine::Evaded => out.push_str(&self.evaded),
                    LastLine::Hit(damage) => {
                        if let Some((pre, suf)) = &self.hit_parts {
                            let _ = write!(out, "{pre}{damage}{suf}");
                        } else {
                            out.push_str(&tr!(speech, "strike-hit", damage = damage));
                        }
                    }
                    LastLine::Blocked(damage) => {
                        if let Some((pre, suf)) = &self.guarded_parts {
                            let _ = write!(out, "{pre}{damage}{suf}");
                        } else {
                            out.push_str(&tr!(speech, "strike-guarded", damage = damage));
                        }
                    }
                }
            }
            _ => out.push_str(if key.guard {
                &self.keys_guard
            } else {
                &self.keys_open
            }),
        }
    }
}

fn refresh(
    bout: Option<Res<Bout>>,
    speech: Res<Speech>,
    mut cache: Local<ReadoutCache>,
    mut board: Single<&mut Visibility, With<Board>>,
    added: Query<(), Added<Row>>,
    mut rows: Query<(&Row, &mut Text)>,
) {
    let key = bout.as_deref().and_then(Bout::readout_key);
    board.set_if_neq(if key.is_some() {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    });

    let speech_tick = speech.last_changed();
    let locale_changed = cache.speech_tick != Some(speech_tick);
    if locale_changed {
        cache.reload(&speech, speech_tick);
    }
    let has_added = !added.is_empty();
    let prev = cache.last_key;
    if !locale_changed && !has_added && prev == Some(key) {
        return;
    }

    let prev_key = prev.flatten();
    for (row, mut text) in &mut rows {
        let cap = cache.row_capacity(row.0);
        if text.0.capacity() < cap {
            let len = text.0.len();
            text.0.reserve(cap - len);
        }
        match key {
            None => {
                if !text.0.is_empty() {
                    text.0.clear();
                }
            }
            Some(current) => {
                let dirty = locale_changed
                    || has_added
                    || match (row.0, prev_key) {
                        (_, None) => true,
                        (0, Some(old)) => old.health != current.health,
                        (1..=CURRENT_ROW, Some(old)) => {
                            old.prior != current.prior || old.last != current.last
                        }
                        (_, Some(old)) => old.guard != current.guard,
                    };
                if dirty {
                    cache.write_row(&speech, row.0, current, &mut text.0);
                }
            }
        }
    }
    cache.last_key = Some(key);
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

#[cfg(test)]
mod wave_q1b_tests {
    use super::*;

    fn attacker(bout: &Bout) -> Attacker {
        Attacker {
            at: PositionMm([0, bout.centre.0[1], 1500]),
            facing: Vec3::NEG_Z,
            sight: true,
            busy: false,
            moving: false,
            dodge_ticks: None,
            tea: false,
        }
    }

    fn swing(bout: &mut Bout, weight: StrikeWeight, guard: bool) {
        let actor = attacker(bout);
        bout.tick(
            Input {
                strike: Some(weight),
                guard: guard != bout.guard,
            },
            &actor,
        );
        for _ in 0..100 {
            bout.tick(Input::default(), &actor);
            if bout.action.phase() == ActionPhase::Neutral {
                return;
            }
        }
        panic!("strike did not finish");
    }

    #[test]
    fn incoming_cues_do_not_record_swings() {
        use crate::live::tests::{client, frame};
        let mut app = client();
        for cue in [Cue::Guard, Cue::LightStrike, Cue::HeavyStrike] {
            app.world_mut().write_message(cue);
            frame(&mut app, 17);
            let bout = app.world().resource::<Bout>();
            assert_eq!(bout.last, None);
            assert_eq!(bout.prior, [None; PRIOR_SWINGS]);
        }
    }

    #[test]
    fn guard_order_and_equal_blocks_survive_until_evicted() {
        use StrikeWeight::{Heavy, Light};
        for (first, second, damages) in [(Light, Heavy, [2, 3]), (Heavy, Light, [3, 2])] {
            let mut bout = Bout::new(crate::REGION, Vec3::ZERO, Vec3::Z);
            swing(&mut bout, Light, false);
            swing(&mut bout, Heavy, false);
            swing(&mut bout, first, true);
            swing(&mut bout, second, true);
            let [a, b] = damages.map(LastLine::Blocked);
            let key = bout.readout_key().unwrap();
            assert_eq!(
                key.prior,
                [Some(LastLine::Hit(10)), Some(LastLine::Hit(15)), Some(a)]
            );
            assert_eq!(key.last, b);
            swing(&mut bout, second, true);
            let key = bout.readout_key().unwrap();
            assert_eq!(key.prior, [Some(LastLine::Hit(15)), Some(a), Some(b)]);
            assert_eq!(key.last, b);
        }
    }

    #[test]
    fn guard_buffer_and_early_misses_leave_history_empty_until_final_tick() {
        let mut bout = Bout::new(crate::REGION, Vec3::ZERO, Vec3::Z);
        let mut actor = attacker(&bout);
        actor.sight = false;
        bout.tick(
            Input {
                guard: true,
                strike: None,
            },
            &actor,
        );
        let strike = || Input {
            strike: Some(StrikeWeight::Light),
            guard: false,
        };
        bout.tick(strike(), &actor);
        bout.tick(strike(), &actor);
        for _ in 2..STARTUP_TICKS + ACTIVE_TICKS - 1 {
            bout.tick(Input::default(), &actor);
        }
        assert_eq!(bout.last, None);
        assert_eq!(bout.tick(Input::default(), &actor), None);
        assert_eq!(bout.last, Some(StrikeOutcome::Missed));
        assert_eq!(bout.prior, [None; PRIOR_SWINGS]);
    }

    #[test]
    fn down_overrides_current_until_dummy_restoration_clears_all_swings() {
        let mut bout = Bout::new(crate::REGION, Vec3::ZERO, Vec3::Z);
        for _ in 0..4 {
            swing(&mut bout, StrikeWeight::Heavy, false);
        }
        let key = bout.readout_key().unwrap();
        assert_eq!(key.last, LastLine::Down);
        assert_eq!(key.prior, [Some(LastLine::Hit(15)); 3]);
        let actor = attacker(&bout);
        for _ in 0..=DOWN_TICKS {
            bout.tick(Input::default(), &actor);
        }
        assert_eq!(bout.dummy.health(), DUMMY_HEALTH);
        assert_eq!(bout.prior, [None; PRIOR_SWINGS]);
        assert_eq!(bout.last, None);
    }

    #[test]
    fn steady_state_and_updating_practice_refresh_allocate_zero_heap() {
        #[derive(Resource, Default)]
        struct Meter {
            before: u64,
            allocs: u64,
        }
        fn meter_start(mut meter: ResMut<Meter>) {
            meter.before = crate::heap::count();
        }
        fn meter_stop(mut meter: ResMut<Meter>) {
            meter.allocs += crate::heap::count() - meter.before;
        }

        let mut world = World::new();
        let mut bout = Bout::new(crate::REGION, Vec3::ZERO, Vec3::Z);
        bout.near = true;
        world.insert_resource(bout);
        world.insert_resource(Speech::new("en-US"));
        world.insert_resource(Meter::default());

        let mut startup = Schedule::default();
        startup.add_systems(board);
        startup.run(&mut world);

        let mut update = Schedule::default();
        update.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
        update.add_systems((meter_start, refresh, meter_stop).chain());

        let read_rows = |world: &mut World| -> [String; 6] {
            let mut out = std::array::from_fn(|_| String::new());
            for (row, text) in world.query::<(&Row, &Text)>().iter(world) {
                out[row.0].clone_from(&text.0);
            }
            out
        };

        // Initial populate + warm steady frame.
        update.run(&mut world);
        update.run(&mut world);

        // Steady-state visible frames must perform 0 heap allocations.
        world.resource_mut::<Meter>().allocs = 0;
        for _ in 0..60 {
            update.run(&mut world);
        }
        assert_eq!(
            world.resource::<Meter>().allocs,
            0,
            "steady-state practice::refresh must allocate 0 heap"
        );

        // The fifth swing changes the history while repeating the current result.
        use StrikeWeight::{Heavy, Light};
        world.resource_mut::<Meter>().allocs = 0;
        for (weight, guard) in [(Light, false), (Heavy, false), (Light, true), (Heavy, true)] {
            swing(&mut world.resource_mut::<Bout>(), weight, guard);
            update.run(&mut world);
            if weight == Light && !guard {
                assert_eq!(read_rows(&mut world)[1..5], ["", "", "", "1 Hit   -10"]);
            }
        }
        let rows = read_rows(&mut world);
        assert_eq!(
            rows[1..5],
            [
                "1 Hit   -10",
                "2 Hit   -15",
                "3 Guarded   -2",
                "4 Guarded   -3"
            ]
        );
        swing(&mut world.resource_mut::<Bout>(), Heavy, true);
        update.run(&mut world);
        let full = read_rows(&mut world);
        assert_eq!(
            full[1..5],
            [
                "1 Hit   -15",
                "2 Guarded   -2",
                "3 Guarded   -3",
                "4 Guarded   -3"
            ]
        );
        let expected = world
            .resource::<Bout>()
            .readout(world.resource::<Speech>())
            .unwrap();
        assert_eq!(full[0], expected[0]);
        assert_eq!(full[5], expected[2]);
        update.run(&mut world);
        assert_eq!(read_rows(&mut world), full);

        // Hide and re-show also allocate 0 heap.
        {
            let mut b = world.resource_mut::<Bout>();
            b.near = false;
            b.idle_ticks = READOUT_TICKS;
        }
        update.run(&mut world);
        assert_eq!(read_rows(&mut world), [""; 6]);
        world.resource_mut::<Bout>().near = true;
        update.run(&mut world);
        assert_eq!(read_rows(&mut world), full);
        for outcome in [
            StrikeOutcome::Missed,
            StrikeOutcome::Evaded,
            world.resource::<Bout>().last.unwrap(),
        ] {
            world.resource_mut::<Bout>().last = Some(outcome);
            update.run(&mut world);
            let expected = world
                .resource::<Bout>()
                .readout(world.resource::<Speech>())
                .unwrap();
            assert_eq!(read_rows(&mut world)[4], format!("4 {}", expected[1]));
        }
        assert_eq!(
            world.resource::<Meter>().allocs,
            0,
            "updating practice::refresh must allocate 0 heap"
        );

        // Locale switch refreshes all rows and matches Bout::readout.
        world.insert_resource(Speech::new("ja-JP"));
        update.run(&mut world);
        let expected_ja = world
            .resource::<Bout>()
            .readout(world.resource::<Speech>())
            .unwrap();
        let rows = read_rows(&mut world);
        assert_eq!(
            rows[1..5],
            [
                "1 Meichuu   -15",
                "2 Guard sareta   -2",
                "3 Guard sareta   -3",
                "4 Guard sareta   -3"
            ]
        );
        assert_eq!(rows[0], expected_ja[0]);
        assert_eq!(rows[5], expected_ja[2]);

        let mut next = Bout::new(
            RegionId {
                x: 1,
                ..crate::REGION
            },
            Vec3::ZERO,
            Vec3::Z,
        );
        next.near = true;
        world.insert_resource(next);
        update.run(&mut world);
        let rows = read_rows(&mut world);
        assert_eq!(rows[1..4], [""; 3]);
        assert_eq!(rows[4], world.resource::<Speech>().label("dummy-open"));
    }

    #[test]
    fn input_owner_clears_unticked_strikes_and_blocks_guard_and_strike_edges() {
        use crate::live::tests::{client, frame, press};
        use KeyCode::*;
        for toggle in [KeyK, F10] {
            let mut app = client();
            crate::framing::register(&mut app);
            press(&mut app, KeyJ);
            press(&mut app, KeyH);
            frame(&mut app, 0);
            let input = app.world().resource::<Input>();
            assert!(input.guard && input.strike.is_some());
            for edge in [true, false, true] {
                app.world_mut()
                    .resource_mut::<ButtonInput<KeyCode>>()
                    .reset_all();
                if edge {
                    press(&mut app, toggle);
                }
                for key in [KeyJ, KeyN, KeyH] {
                    press(&mut app, key);
                }
                frame(&mut app, 0);
                let input = app.world().resource::<Input>();
                assert!(!input.guard && input.strike.is_none());
            }
        }
    }

    #[test]
    fn outside_sanctuary_keys_queue_use_skill_while_sanctuary_keeps_dummy() {
        let mut atlas =
            elnath_sim::Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        let clearing = atlas
            .region([0, 0])
            .unwrap()
            .training_clearing()
            .expect("clearing outside sanctuary");

        // Move the player out of sanctuary into the clearing.
        for _ in 0..2_000 {
            let at = atlas.region([0, 0]).unwrap().actor(0).unwrap();
            let dx = i64::from(clearing.0[0] - at.0[0]);
            let dz = i64::from(clearing.0[2] - at.0[2]);
            let dist = (dx * dx + dz * dz).isqrt() + 1;
            if dist <= 100 {
                break;
            }
            let step = dist.min(i64::from(elnath_sim::MM_PER_TICK));
            atlas
                .step(&[elnath_sim::RegionIntent::Move([
                    (dx * step / dist) as i16,
                    0,
                    (dz * step / dist) as i16,
                ])])
                .unwrap();
        }
        let at = atlas.region([0, 0]).unwrap().actor(0).unwrap();
        assert!(
            !atlas
                .region([0, 0])
                .unwrap()
                .in_sanctuary([at.0[0], at.0[2]])
        );

        let mut world = World::new();
        world.insert_resource(RegionJournal::new(atlas));
        world.insert_resource(Input::default());
        world.insert_resource(live::QueuedIntent::default());
        world.insert_resource(Bout::new(crate::REGION, Vec3::ZERO, Vec3::Z));
        world.init_resource::<bevy::ecs::message::Messages<Cue>>();
        world.spawn((Player, live::Motion::new(at), Transform::default()));

        let mut schedule = Schedule::default();
        schedule.add_systems(fight);

        for (inp, expected_skill) in [
            (
                Input {
                    strike: Some(StrikeWeight::Light),
                    guard: false,
                },
                elnath_sim::PRIMITIVE_LIGHT_STRIKE,
            ),
            (
                Input {
                    strike: Some(StrikeWeight::Heavy),
                    guard: false,
                },
                elnath_sim::PRIMITIVE_HEAVY_STRIKE,
            ),
            (
                Input {
                    strike: None,
                    guard: true,
                },
                elnath_sim::PRIMITIVE_GUARD_STANCE,
            ),
        ] {
            world.resource_mut::<live::QueuedIntent>().0 = None;
            *world.resource_mut::<Input>() = inp;
            schedule.run(&mut world);
            assert_eq!(
                world.resource::<live::QueuedIntent>().0,
                Some(elnath_sim::RegionIntent::UseSkill {
                    skill: expected_skill,
                    target: None,
                    aim: [0, 1_000],
                }),
                "outside sanctuary should queue UseSkill for {expected_skill:?}"
            );
            assert!(
                !world.resource::<Bout>().guard,
                "outside sanctuary H must not toggle plaza dummy guard"
            );
        }

        // Inside sanctuary, J/N/H still drive the local dummy and leave QueuedIntent empty.
        let sanctuary_atlas =
            elnath_sim::Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        let spawn = sanctuary_atlas.region([0, 0]).unwrap().actor(0).unwrap();
        assert!(
            sanctuary_atlas
                .region([0, 0])
                .unwrap()
                .in_sanctuary([spawn.0[0], spawn.0[2]])
        );
        world.insert_resource(RegionJournal::new(sanctuary_atlas));
        world.resource_mut::<live::QueuedIntent>().0 = None;
        *world.resource_mut::<Input>() = Input {
            strike: None,
            guard: true,
        };
        schedule.run(&mut world);
        assert_eq!(world.resource::<live::QueuedIntent>().0, None);
        assert!(world.resource::<Bout>().guard);
    }
}
