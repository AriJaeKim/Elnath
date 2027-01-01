//! Presentation only. Original hand presets per side, with timing keyed to
//! Handcraft contact landmarks (see NOTICE). Never receipts, saves or replay.
use super::{Joint, blend, smooth, turn};
use crate::ajian_gestures::conversational_hands::Hand;
use bevy::prelude::*;
use bevy_vrm1::prelude::*;
use elnath_sim::Task;

const DIGITS: usize = 5;
const THUMB: usize = 4;

/// Where the saucer sits in the hand: metres along it from the wrist, then out
/// of the palm.
pub(crate) const SAUCER_GRIP_M: Vec2 = Vec2::new(0.075, 0.022);

// Degrees from the VRM T-pose, in catalog digit order (index, middle, ring,
// little, thumb). A finger row is knuckle, middle and tip flexion, then spread
// toward the thumb. The thumb row is the drop under the palm at its base, two
// joint flexions, then the sweep across the palm. A positive wrist flexes.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Pose {
    wrist: f32,
    digits: [[f32; 4]; DIGITS],
}

// Active range of an adult hand in degrees. Negative flexion extends.
const WRIST_LIMIT: [f32; 2] = [-30., 30.];
/// Physiological wrist dorsiflexion during a power grip, in degrees.
const POWER_GRIP_WRIST_DEG: f32 = -12.;
/// Gentle wrist dorsiflexion during a Napier precision pinch, in degrees.
const PRECISION_GRIP_WRIST_DEG: f32 = -6.;
const FINGER_LIMITS: [[f32; 2]; 4] = [[-15., 90.], [0., 110.], [0., 80.], [-22., 22.]];
const THUMB_LIMITS: [[f32; 2]; 4] = [[-10., 50.], [0., 60.], [-15., 80.], [-25., 35.]];
// Thumb joints flex inward and down instead of straight down like a finger.
const THUMB_FLEX_AXIS: Vec3 = Vec3::new(0., 0.5, -0.866_025_4);
/// A larger bend in a rig's bind pose is taken as a different bone layout, not
/// as curl, and is left out of the limits.
const BIND_BEND_MAX_DEG: f32 = 45.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Preset {
    Relaxed,
    /// Napier power grip: full palmar wrap with physiological wrist dorsiflexion.
    Grip,
    /// Napier precision grip: pad-to-pad thumb-index pinch with relaxed ulnar
    /// pinky cascade for delicate items (tonic, ration, pot, tea leaf).
    Precision,
    OpenWave,
    Fist,
    /// Fingers hooked under a load, thumb over its edge.
    Bundle,
    /// A full wrap around a handle.
    Tool,
    /// Index and thumb pinch a cup by its handle. The other fingers fold into
    /// the palm, clear of the bowl and the saucer.
    Handle,
    /// `Handle` before it closes and after it lets go.
    HandleOpen,
    /// A nearly flat palm under the saucer, thumb on its rim.
    Saucer,
}

/// Napier power-vs-precision grip classification by item kind.
const fn grip_for_item(kind: elnath_core::ItemKind) -> Preset {
    match kind {
        elnath_core::ItemKind::HerbalTonic
        | elnath_core::ItemKind::WayfarerRation
        | elnath_core::ItemKind::Pot
        | elnath_core::ItemKind::TeaLeaf => Preset::Precision,
        elnath_core::ItemKind::Blade
        | elnath_core::ItemKind::Reed
        | elnath_core::ItemKind::Clay
        | elnath_core::ItemKind::Ore => Preset::Grip,
    }
}

/// What stays in the hands after the action that produced it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Held {
    /// Two hands, for gathered material.
    Bundle,
    /// The right hand, for a finished piece of work.
    Tool,
}

impl Held {
    fn presets(self) -> [Preset; 2] {
        match self {
            Self::Bundle => [Preset::Bundle; 2],
            Self::Tool => [Preset::Relaxed, Preset::Tool],
        }
    }
}

impl Preset {
    const fn pose(self) -> Pose {
        let (wrist, digits) = match self {
            // Resting fingers curl more toward the little finger.
            Self::Relaxed => (
                0.,
                [
                    [12., 18., 10., 2.],
                    [16., 22., 12., 0.],
                    [20., 26., 14., -2.],
                    [24., 28., 15., -5.],
                    [8., 10., 8., 2.],
                ],
            ),
            Self::Grip => (
                POWER_GRIP_WRIST_DEG,
                [
                    [55., 65., 35., 1.],
                    [60., 70., 38., 0.],
                    [64., 72., 40., -1.],
                    [68., 72., 40., -3.],
                    [34., 24., 22., 6.],
                ],
            ),
            // Pad-to-pad thumb-index pinch with relaxed ulnar pinky cascade.
            Self::Precision => (
                PRECISION_GRIP_WRIST_DEG,
                [
                    [42., 48., 28., 4.],
                    [30., 36., 20., 0.],
                    [22., 26., 14., -3.],
                    [16., 20., 12., -6.],
                    [24., 18., 14., 8.],
                ],
            ),
            Self::OpenWave => (
                -14.,
                [
                    [-4., 2., 0., 10.],
                    [-6., 0., 0., 1.],
                    [-4., 2., 2., -8.],
                    [-2., 4., 3., -18.],
                    [-4., 2., 0., -18.],
                ],
            ),
            // The thumb folds under the curled index, not through it.
            Self::Fist => (
                4.,
                [
                    [82., 98., 60., 0.],
                    [86., 100., 62., 0.],
                    [88., 102., 64., 0.],
                    [88., 100., 62., -2.],
                    [50., 36., 50., -2.],
                ],
            ),
            Self::Bundle => (
                POWER_GRIP_WRIST_DEG,
                [
                    [50., 58., 28., 3.],
                    [54., 64., 32., 0.],
                    [58., 66., 34., -2.],
                    [60., 66., 34., -4.],
                    [22., 18., 16., 0.],
                ],
            ),
            Self::Tool => (
                POWER_GRIP_WRIST_DEG,
                [
                    [62., 74., 38., 1.],
                    [66., 78., 42., 0.],
                    [70., 80., 44., -1.],
                    [74., 80., 44., -3.],
                    [38., 28., 28., 4.],
                ],
            ),
            Self::Handle => (
                0.,
                [
                    [85., 75., 0., -20.],
                    [48., 69., 48., 2.],
                    [84., 110., 40., 2.],
                    [86., 100., 34., -2.],
                    [35., 20., 15., -24.],
                ],
            ),
            Self::HandleOpen => (
                0.,
                [
                    [50., 30., 0., 0.],
                    [36., 52., 36., 2.],
                    [58., 81., 30., 2.],
                    [64., 75., 26., -2.],
                    [50., 0., 15., -25.],
                ],
            ),
            Self::Saucer => (
                0.,
                [
                    [6., 14., 8., 8.],
                    [8., 16., 10., 1.],
                    [10., 18., 11., -6.],
                    [12., 20., 12., -12.],
                    [6., 8., 6., -10.],
                ],
            ),
        };
        Pose { wrist, digits }
    }
}

// Source frame, wrist flexion in degrees, percent closed from the open preset
// to the closed one per digit.
struct Key(u16, i8, [u8; DIGITS]);

const PICKUP_GRIP: &[Key] = &[
    Key(0, 0, [60; DIGITS]),
    Key(38, -9, [75, 60, 60, 60, 75]),
    Key(64, 12, [100; DIGITS]),
    Key(118, 17, [100; DIGITS]),
    Key(148, -5, [75, 60, 60, 60, 75]),
    Key(190, 0, [60; DIGITS]),
];
const RELEASE_START: u16 = 185;
const RELEASE_END: u16 = 217;
const CARRY_FRAMES: u16 = 263;
const CARRY_HOLD: &[Key] = &[
    Key(0, 0, [100; DIGITS]),
    Key(65, -12, [100; DIGITS]),
    Key(131, -12, [100; DIGITS]),
    Key(142, -12, [100, 100, 100, 100, 45]),
    Key(158, -12, [100; DIGITS]),
    Key(RELEASE_START, -12, [100; DIGITS]),
    Key(RELEASE_END, 0, [0; DIGITS]),
    Key(CARRY_FRAMES, 0, [0; DIGITS]),
];
const GIFT_OFFER: &[Key] = &[
    Key(0, 5, [100; DIGITS]),
    Key(93, -15, [100; DIGITS]),
    Key(112, -17, [100; DIGITS]),
    Key(153, -12, [0; DIGITS]),
    Key(212, 0, [0; DIGITS]),
];

impl Pose {
    fn sample(keys: &[Key], phase: f32, open: Preset, closed: Preset) -> Self {
        let (mut pose, closed) = (open.pose(), closed.pose());
        let [_, .., last] = keys else {
            return pose;
        };
        // A NaN phase reads as the first frame, so it can never poison the
        // damped pose.
        let phase = if phase.is_nan() { 0. } else { phase };
        let frame = phase.clamp(0., 1.) * f32::from(last.0);
        let i = keys.partition_point(|k| f32::from(k.0) < frame).max(1);
        let (a, b) = (&keys[i - 1], &keys[i]);
        let t = smooth((frame - f32::from(a.0)) / f32::from(b.0 - a.0));
        // The difference form keeps a constant wrist angle exact through
        // thumb-only keyframes.
        pose.wrist = super::lerp(a.1.into(), b.1.into(), t);
        for (d, digit) in pose.digits.iter_mut().enumerate() {
            let closure = f32::from(a.2[d]).lerp(b.2[d].into(), t) * 0.01;
            for (angle, end) in digit.iter_mut().zip(closed.digits[d]) {
                *angle = angle.lerp(end, closure);
            }
        }
        pose
    }

    fn mix(mut self, end: Self, t: f32) -> Self {
        self.wrist = self.wrist.lerp(end.wrist, t);
        let angles = self.digits.as_flattened_mut().iter_mut();
        for (angle, end) in angles.zip(end.digits.as_flattened()) {
            *angle = angle.lerp(*end, t);
        }
        self
    }

    // Damping angles keeps every step between two poses inside the limits.
    fn nudge(&mut self, target: &Self, dt: f32) {
        self.wrist.smooth_nudge(&target.wrist, DECAY_PER_S, dt);
        let angles = self.digits.as_flattened_mut().iter_mut();
        for (angle, next) in angles.zip(target.digits.as_flattened()) {
            angle.smooth_nudge(next, DECAY_PER_S, dt);
        }
    }

    // Slot 0 is the wrist, then three links per digit. `sign` mirrors the
    // left hand (1) onto the right (-1).
    #[cfg(test)]
    fn joint_delta(&self, slot: usize, sign: f32) -> Quat {
        self.bounded_delta(slot, sign, 0.)
    }

    // `bend` is the finger flexion in degrees that the rig's bind pose already
    // has. The limits hold for the sum, so a curled rig neither folds past the
    // palm nor stays hyperextended.
    fn bounded_delta(&self, slot: usize, sign: f32, bend: f32) -> Quat {
        let radians =
            |angle: f32, [low, high]: [f32; 2]| sign * angle.clamp(low, high).to_radians();
        if slot == 0 {
            return turn(Vec3::Z, -radians(self.wrist, WRIST_LIMIT));
        }
        let (digit, link) = ((slot - 1) / 3, (slot - 1) % 3);
        let thumb = digit == THUMB;
        let limits = if thumb { THUMB_LIMITS } else { FINGER_LIMITS };
        let [low, high] = limits[link];
        let flex = radians(self.digits[digit][link], [low - bend, high - bend]);
        let side = radians(self.digits[digit][3], limits[3]);
        match (thumb, link) {
            (true, 0) => turn(Vec3::Y, side) * turn(Vec3::Z, -flex),
            (true, _) => turn(THUMB_FLEX_AXIS, flex),
            (false, 0) => turn(Vec3::Y, -side) * turn(Vec3::Z, -flex),
            (false, _) => turn(Vec3::Z, -flex),
        }
    }
}

const CARRY_S: f32 = 1.25;
/// Travel from the clip to both supporting palms, or back to the clip.
const SUPPORT_S: f32 = 0.30;
/// The load is up and settled here. A walk keeps the take at this point.
const CARRY_KEPT_S: f32 = CARRY_S * 131. / CARRY_FRAMES as f32;
/// Walk blend that counts as carrying something along.
const CARRY_WALK: f32 = 0.3;
/// A long walk still puts the load away after this long.
const CARRY_LONGEST_S: f32 = 8.;
// A crossfade covers 95% of the way in 0.15 s at any step length.
const DECAY_PER_S: f32 = 20.;
const RELEASED: f32 = 1e-3;
// Run blend that closes and reopens the fists. The gap stops flicker.
const SPRINT_ON: f32 = 0.65;
const SPRINT_OFF: f32 = 0.35;
// A clip that turns a digit this far from rest keeps its own idle fingers.
const AUTHORED_RAD: f32 = 0.15;

// What the avatar is doing on this tick.
#[derive(Default, Clone, Copy)]
pub(super) struct Action {
    pub(super) work: Option<Task>,
    pub(super) work_s: f32,
    pub(super) social: Option<Social>,
    /// Tea or an arm gesture, including its release after social input ends.
    pub(super) arms_busy: bool,
    pub(super) dodging: bool,
    pub(super) striking: bool,
    pub(super) guarding: bool,
    pub(super) flying: bool,
    pub(super) walk: f32,
    pub(super) run: f32,
}

/// A greeting with the right hand or a gift with both, and how far it is, 0 to 1.
#[derive(Clone, Copy, Debug)]
pub(super) struct Social {
    pub(super) offer: bool,
    pub(super) phase: f32,
}

#[derive(Clone, Copy, Debug)]
struct Carry {
    held: Held,
    /// Into `CARRY_HOLD`, in seconds.
    take_s: f32,
    /// Since the load was picked up.
    age_s: f32,
}

impl Carry {
    fn prop_weight(self) -> f32 {
        let frame = self.take_s / CARRY_S * f32::from(CARRY_FRAMES);
        let release = (frame - f32::from(RELEASE_START)) / f32::from(RELEASE_END - RELEASE_START);
        1. - smooth(release)
    }
}

/// Read-only view of the same contact interval sampled by the fingers.
#[derive(Clone, Copy, Debug)]
pub(super) struct Contact {
    pub(super) held: Held,
    pub(super) weight: f32,
}

#[derive(Debug)]
struct Track {
    pose: Pose,
    // Zero leaves the wrist and any authored fingers to the clip.
    weight: f32,
}

impl Default for Track {
    fn default() -> Self {
        Self {
            pose: Preset::Relaxed.pose(),
            weight: 0.,
        }
    }
}

#[derive(Default, Debug)]
pub(super) struct Layer {
    carry: Option<Carry>,
    interrupted: bool,
    // Reversible phase. Keep it even if the carry itself is cancelled.
    support: f32,
    sprint: bool,
    // Left, right. Each hand fades on its own.
    tracks: [Track; 2],
}

impl Layer {
    pub(super) fn bundle_weight(&self) -> f32 {
        smooth(self.support)
    }

    pub(super) fn contact(&self) -> Option<Contact> {
        let carry = self.carry?;
        if self.interrupted || (carry.held == Held::Bundle && self.support < 1.) {
            return None;
        }
        let weight = carry.prop_weight();
        (weight > 0.).then_some(Contact {
            held: carry.held,
            weight,
        })
    }

    pub(super) fn carry(&mut self, held: Held) {
        self.carry = Some(Carry {
            held,
            take_s: 0.,
            age_s: 0.,
        });
    }

    /// Which hands speech may shape. A grip, a carried load, a greeting palm, a
    /// fist, a cup and a saucer all come first.
    pub(super) fn free_hands(&self, action: &Action, tea: bool) -> [bool; 2] {
        let busy = tea || action.work.is_some() || action.striking || action.guarding;
        self.presets(action)
            .map(|preset| preset == Preset::Relaxed && !busy && !action.dodging)
    }

    fn presets(&self, action: &Action) -> [Preset; 2] {
        use Preset::*;
        let held = self.carry.map_or([Relaxed; 2], |c| c.held.presets());
        if action.dodging || action.guarding {
            [Fist; 2]
        } else if action.striking {
            // Only the right arm strikes.
            [held[0], Fist]
        } else if let Some(social) = action.social {
            // A gift takes both hands. A greeting leaves the left one busy.
            [if social.offer { OpenWave } else { held[0] }, OpenWave]
        } else if let Some(task) = action.work {
            match task {
                // Only the right arm reaches while gathering.
                Task::Gather => [Relaxed, Grip],
                Task::Craft(kind) => [grip_for_item(kind); 2],
                Task::Barter { wanted, .. } => [grip_for_item(wanted); 2],
            }
        } else if self.carry.is_some() {
            held
        } else if action.flying || self.sprint {
            [Fist; 2]
        } else {
            [Relaxed; 2]
        }
    }

    fn target(&self, preset: Preset, action: &Action) -> Pose {
        match preset {
            Preset::Bundle | Preset::Tool => {
                let phase = self.carry.map_or(1., |c| c.take_s / CARRY_S);
                Pose::sample(CARRY_HOLD, phase, Preset::Relaxed, preset)
            }
            Preset::Grip | Preset::Precision => {
                let gather = action.work == Some(Task::Gather);
                let phase = (action.work_s * if gather { 1. } else { 2. }).fract();
                let mut pose = Pose::sample(PICKUP_GRIP, phase, Preset::Relaxed, preset);
                if !gather {
                    pose.wrist = preset.pose().wrist;
                }
                pose
            }
            Preset::OpenWave => match action.social {
                Some(Social { offer: true, phase }) => {
                    Pose::sample(GIFT_OFFER, phase, preset, Preset::Grip)
                }
                _ => preset.pose(),
            },
            _ => preset.pose(),
        }
    }

    pub(super) fn advance(&mut self, action: &Action, dt: f32) {
        // NaN or negative time holds the hands where they are.
        let dt = if dt.is_finite() { dt.max(0.) } else { 0. };
        // A strike or wave borrows the hand without resetting the carry clock.
        self.interrupted = action.striking || action.social.is_some() || action.arms_busy;
        let gift = action.social.is_some_and(|s| s.offer);
        let busy = action.dodging || action.guarding || action.work.is_some() || gift;
        self.carry = self.carry.filter(|_| !busy).and_then(|mut carry| {
            carry.age_s += dt;
            let along = action.walk > CARRY_WALK && carry.age_s < CARRY_LONGEST_S;
            carry.take_s = if along && carry.take_s <= CARRY_KEPT_S {
                (carry.take_s + dt).min(CARRY_KEPT_S)
            } else {
                carry.take_s + dt
            };
            (carry.take_s < CARRY_S).then_some(carry)
        });
        // Keep the palms together through the prop's own release, then lower
        // them. Interruptions hide the prop immediately but reverse the reach.
        let supporting = !self.interrupted
            && self
                .carry
                .is_some_and(|c| c.held == Held::Bundle && c.prop_weight() > 0.);
        let step = dt / SUPPORT_S;
        self.support = (self.support + if supporting { step } else { -step }).clamp(0., 1.);
        let threshold = if self.sprint { SPRINT_OFF } else { SPRINT_ON };
        self.sprint = action.run > threshold;
        for (side, preset) in self.presets(action).into_iter().enumerate() {
            let target = self.target(preset, action);
            let track = &mut self.tracks[side];
            track.pose.nudge(&target, dt);
            let active = f32::from(preset != Preset::Relaxed);
            track.weight.smooth_nudge(&active, DECAY_PER_S, dt);
            if active == 0. && track.weight < RELEASED {
                track.weight = 0.;
            }
        }
    }
}

struct Link {
    joint: Joint,
    slot: usize,
    side: usize,
    // Flexion of the bind pose in degrees. Zero for the wrist and the thumb.
    bend: f32,
}

// Downward angle in degrees of a model-space vector, in the plane that flexion
// turns in. None when it does not run out along the hand.
fn bind_flex(along: Vec3, sign: f32) -> Option<f32> {
    let out = along.is_finite() && sign * along.x > 1e-5;
    out.then(|| (-along.y).atan2(sign * along.x).to_degrees())
}

// Only knuckles and middle joints can be measured: a tip has no child bone.
fn measure_bends(links: &mut [Link]) {
    for i in 0..links.len() {
        let Link {
            joint, slot, side, ..
        } = links[i];
        if !(1..=THUMB * 3).contains(&slot) || (slot - 1) % 3 == 2 {
            continue;
        }
        let find = |slot| {
            links
                .iter()
                .find(|l| (l.side, l.slot) == (side, slot))
                .map(|l| l.joint)
        };
        let sign = [1., -1.][side];
        let flex = |from: Joint, to| {
            find(to).and_then(|to| bind_flex(from.model.rotation * to.rest.translation, sign))
        };
        // A knuckle curls against the palm, which a bind pose may tilt.
        let before = if (slot - 1) % 3 == 0 {
            find(0).and_then(|wrist| {
                bind_flex(joint.model.translation - wrist.model.translation, sign)
            })
        } else {
            find(slot - 1).and_then(|before| flex(before, slot))
        };
        let bend = before
            .zip(flex(joint, slot + 1))
            .map(|(before, own)| own - before);
        links[i].bend = bend.filter(|b| b.abs() <= BIND_BEND_MAX_DEG).unwrap_or(0.);
    }
}

// Where the right index finger and thumb meet on a handle, from the wrist and
// in the axes of the bind pose: halfway between their last joints. The preset
// and the bones never change, so this is measured once.
fn measure_pinch(links: &[Link]) -> Option<Vec3> {
    let find = |slot| links.iter().find(|l| (l.side, l.slot) == (1, slot));
    let closed = Preset::Handle.pose();
    let last_joint = |digit: usize| {
        let first = 1 + digit * 3;
        let mut at = find(first)?.joint.model.translation;
        let mut turned = Quat::IDENTITY;
        for slot in first..first + 2 {
            let [link, next] = [find(slot)?, find(slot + 1)?];
            turned *= closed.bounded_delta(slot, -1., link.bend);
            at += turned * (next.joint.model.translation - link.joint.model.translation);
        }
        Some(at)
    };
    let meet = (last_joint(0)? + last_joint(THUMB)?) / 2.;
    let from_wrist = meet - find(0)?.joint.model.translation;
    from_wrist.is_finite().then_some(from_wrist)
}

#[derive(Default)]
pub(super) struct Hands {
    links: Vec<Link>,
    /// None without a full right index finger and thumb.
    pub(super) pinch: Option<Vec3>,
}

/// Both hands while they hold the tea things.
#[derive(Clone, Copy, Debug)]
pub(super) struct Tea {
    pub(super) weight: f32,
    /// How far the right fingers have closed on the cup's handle.
    pub(super) grip: f32,
    pub(super) wrists: [Quat; 2],
}

// Actions override the clip. At rest a digit the clip leaves alone takes the
// relaxed curl, fading out as the sampled rotation departs from the bind pose.
fn digit_weight(action: f32, sampled: Quat, rest: Quat) -> f32 {
    let idle = 1. - smooth(sampled.angle_between(rest) / AUTHORED_RAD);
    // An unbounded weight would turn into NaN here and drop the grip.
    let action = action.clamp(0., 1.);
    action + (1. - action) * idle
}

impl Hands {
    pub(super) fn bind(root: &EntityRef, joint: impl Fn(Entity) -> Option<Joint>) -> Self {
        let mut links = Vec::new();
        macro_rules! hand {
            ($side:expr, $($role:ty),+ $(,)?) => {
                for (slot, link) in [$(root.get::<$role>().and_then(|b| joint(b.0))),+]
                    .into_iter().enumerate()
                {
                    if let Some(joint) = link {
                        links.push(Link { joint, slot, side: $side, bend: 0. });
                    }
                }
            };
        }
        hand!(
            0,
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
            1,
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
        measure_bends(&mut links);
        let pinch = measure_pinch(&links);
        Self { links, pinch }
    }

    /// Wrists and fingers of the hands that follow speech, over the pose of
    /// `blend_hands`. Missing bones were never bound.
    pub(super) fn blend_speech(
        &self,
        speech: [Option<Hand>; 2],
        mut apply: impl FnMut(Entity, &dyn Fn(Quat) -> Quat),
    ) {
        for &Link {
            joint,
            slot,
            side,
            bend,
        } in &self.links
        {
            let Some(hand) = speech[side] else {
                continue;
            };
            let (target, weight) = if slot == 0 {
                (joint.rotated(hand.wrist), hand.weights[2])
            } else {
                let pose = Pose {
                    wrist: 0.,
                    digits: hand.digits,
                };
                let delta = pose.bounded_delta(slot, [1., -1.][side], bend);
                (joint.rotated(delta), hand.weights[3])
            };
            apply(joint.entity, &|posed| blend(posed, target, weight));
        }
    }

    // Passes each bound joint a map from its sampled rotation to the posed one.
    // Missing bones were never bound.
    pub(super) fn blend_hands(
        &self,
        layer: &Layer,
        bundle: Option<(f32, [Quat; 2])>,
        // Of an arm that a gesture has taken over.
        wrists: [Option<(f32, Quat)>; 2],
        tea: Option<Tea>,
        mut apply: impl FnMut(Entity, &dyn Fn(Quat) -> Quat),
    ) {
        // An open palm under the saucer and a pinch on the cup's handle.
        let tea = tea.map(|tea| {
            let cup = Preset::HandleOpen
                .pose()
                .mix(Preset::Handle.pose(), tea.grip);
            (tea, [Preset::Saucer.pose(), cup])
        });
        for &Link {
            joint,
            slot,
            side,
            bend,
        } in &self.links
        {
            let track = &layer.tracks[side];
            let target = joint.rotated(track.pose.bounded_delta(slot, [1., -1.][side], bend));
            apply(joint.entity, &|sampled| {
                let weight = if slot == 0 {
                    track.weight
                } else {
                    digit_weight(track.weight, sampled, joint.rest.rotation)
                };
                let mut posed = blend(sampled, target, weight);
                if let (0, Some((weight, twist))) = (slot, bundle) {
                    // Roll about the forearm before the take's wrist flexion.
                    posed = blend(posed, joint.over(posed, twist[side]), weight);
                }
                if let (0, Some((weight, wrist))) = (slot, wrists[side]) {
                    posed = blend(posed, joint.rotated(wrist), weight);
                }
                let Some((tea, hands)) = &tea else {
                    return posed;
                };
                let held = if slot == 0 {
                    tea.wrists[side]
                } else {
                    hands[side].bounded_delta(slot, [1., -1.][side], bend)
                };
                blend(posed, joint.rotated(held), tea.weight)
            });
        }
    }
}

// The same VRM roles for binding, articulated gait and allocation checks.
// Keep the expected order independent of Hands::bind so swapped links fail.
#[cfg(test)]
pub(super) fn spawn_hands(world: &mut World, root: Entity) -> [[Entity; 16]; 2] {
    macro_rules! bones {
        ($($role:ident),+ $(,)?) => {
            [$({
                let id = world.spawn(Transform::default()).id();
                world.entity_mut(root).insert($role(id));
                id
            }),+]
        };
    }
    [
        bones!(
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
        ),
        bones!(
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
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::super::STEP_S;
    use super::*;

    const PRESETS: [Preset; 10] = [
        Preset::Relaxed,
        Preset::Grip,
        Preset::Precision,
        Preset::OpenWave,
        Preset::Fist,
        Preset::Bundle,
        Preset::Tool,
        Preset::Handle,
        Preset::HandleOpen,
        Preset::Saucer,
    ];
    const GREET: Social = Social {
        offer: false,
        phase: 0.,
    };
    const LEFT: usize = 0;
    const RIGHT: usize = 1;

    impl Pose {
        fn gap(&self, other: &Self) -> f32 {
            self.digits
                .as_flattened()
                .iter()
                .zip(other.digits.as_flattened())
                .map(|(a, b)| (a - b).abs())
                .fold((self.wrist - other.wrist).abs(), f32::max)
        }

        fn takes(steps: usize) -> impl Iterator<Item = Self> {
            [
                (PICKUP_GRIP, Preset::Relaxed, Preset::Grip),
                (PICKUP_GRIP, Preset::Relaxed, Preset::Precision),
                (CARRY_HOLD, Preset::Relaxed, Preset::Bundle),
                (CARRY_HOLD, Preset::Relaxed, Preset::Tool),
                (GIFT_OFFER, Preset::OpenWave, Preset::Grip),
            ]
            .into_iter()
            .flat_map(move |(keys, open, closed)| {
                (0..=steps).map(move |i| Self::sample(keys, i as f32 / steps as f32, open, closed))
            })
        }
    }

    fn joint(entity: Entity) -> Option<Joint> {
        Some(Joint {
            entity,
            model: default(),
            rest: default(),
        })
    }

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
    fn thumbs_clear_every_finger_of_each_bundled_glove() {
        use bevy::gltf::gltf;
        use std::path::Path;

        // Every preset, every straight blend between two and each timed take.
        let mut poses: Vec<_> = Pose::takes(12).collect();
        for (i, from) in PRESETS.into_iter().enumerate() {
            for to in &PRESETS[i + 1..] {
                poses.extend((0..=8).map(|t| from.pose().mix(to.pose(), t as f32 / 8.)));
            }
        }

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
                let digits = [
                    ["IndexProximal", "IndexIntermediate", "IndexDistal"],
                    ["MiddleProximal", "MiddleIntermediate", "MiddleDistal"],
                    ["RingProximal", "RingIntermediate", "RingDistal"],
                    ["LittleProximal", "LittleIntermediate", "LittleDistal"],
                    ["ThumbMetacarpal", "ThumbProximal", "ThumbDistal"],
                ]
                .map(|roles| {
                    let links = chain(roles);
                    (triangles(links), links.map(|j| binds[j]))
                });
                for (at, &pose) in poses.iter().enumerate() {
                    for limbs in [0., 0.5, 1.] {
                        let [fingers @ .., thumb] = std::array::from_fn::<_, DIGITS, _>(|d| {
                            let (tris, binds) = &digits[d];
                            deform(tris, *binds, pose, 1 + d * 3, sign, limbs)
                        });
                        for (d, finger) in fingers.iter().enumerate() {
                            assert_eq!(
                                (edge_hits(finger, &thumb), edge_hits(&thumb, finger)),
                                (0, 0),
                                "{rig} {side}, digit {d}, pose {at}, limbs {limbs}: {pose:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn presets_and_takes_stay_inside_mirrored_joint_limits() {
        for keys in [PICKUP_GRIP, CARRY_HOLD, GIFT_OFFER] {
            assert!(keys.len() >= 2);
            assert_eq!(keys[0].0, 0);
            assert!(keys.windows(2).all(|w| w[0].0 < w[1].0));
            assert!(keys.iter().all(|k| k.2.iter().all(|&v| v <= 100)));
        }
        let inside = |v: f32, [low, high]: [f32; 2]| v.is_finite() && v >= low && v <= high;
        for pose in PRESETS
            .map(Preset::pose)
            .into_iter()
            .chain(Pose::takes(300))
        {
            // Authored angles never lean on the runtime clamp.
            assert!(inside(pose.wrist, WRIST_LIMIT));
            for (d, digit) in pose.digits.iter().enumerate() {
                let limits = if d == THUMB {
                    THUMB_LIMITS
                } else {
                    FINGER_LIMITS
                };
                assert!(digit.iter().zip(limits).all(|(&v, limit)| inside(v, limit)));
            }
            for slot in 0..16 {
                let l = pose.joint_delta(slot, 1.);
                let r = pose.joint_delta(slot, -1.);
                assert!(l.is_normalized() && r.is_normalized());
                assert!(r.abs_diff_eq(Quat::from_xyzw(l.x, -l.y, -l.z, l.w), 1e-6));
            }
            // Measure the bones themselves. Left fingers point along +X and
            // close toward -Y, so a positive angle is flexion on both hands.
            for slot in 1..=12 {
                let link = pose.joint_delta(slot, 1.) * Vec3::X;
                let flex = (-link.y)
                    .atan2(link.xz().length() * link.x.signum())
                    .to_degrees();
                let [low, high] = [[-15., 90.], [0., 110.], [0., 80.]][(slot - 1) % 3];
                assert!(flex > low - 0.01 && flex < high + 0.01, "{slot}: {flex}");
            }
        }
        // Corrupt angles still give a bounded rotation.
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e9] {
            let pose = Pose {
                wrist: bad,
                digits: [[bad; 4]; DIGITS],
            };
            for slot in 0..16 {
                let delta = pose.joint_delta(slot, 1.);
                assert!(delta.is_normalized() && delta.angle_between(Quat::IDENTITY) < 2.);
            }
        }
    }

    #[test]
    fn presets_read_as_different_hands() {
        let curl = |p: Preset, d: usize| p.pose().digits[d][..3].iter().sum::<f32>();
        for d in 0..THUMB {
            assert!(curl(Preset::OpenWave, d) < 10.);
            assert!((30.0..80.).contains(&curl(Preset::Relaxed, d)));
            assert!((140.0..200.).contains(&curl(Preset::Grip, d)));
            assert!(curl(Preset::Fist, d) > 230.);
        }
        let fan = |p: Preset| p.pose().digits[0][3] - p.pose().digits[3][3];
        assert!(fan(Preset::OpenWave) > 25. && fan(Preset::Relaxed) < 10.);
        // A handle is wrapped tighter than a load, and a saucer lies on a palm
        // that is open but not stretched.
        for d in 0..THUMB {
            assert!(curl(Preset::Tool, d) > curl(Preset::Bundle, d) + 20.);
            assert!((20.0..50.).contains(&curl(Preset::Saucer, d)));
        }
        // The index finger reaches past the folded ones to the handle, and the
        // whole hand is looser before it closes.
        for d in 1..THUMB {
            assert!(curl(Preset::Handle, d) >= curl(Preset::Handle, 0) + 5.);
        }
        for d in 0..THUMB {
            assert!(curl(Preset::Handle, d) > curl(Preset::HandleOpen, d) + 35.);
        }
        let check = Pose::sample(CARRY_HOLD, 142. / 263., Preset::Relaxed, Preset::Bundle);
        assert!(check.digits[THUMB][0] < 25. && check.digits[2][0] > 50.);
        assert_eq!(
            Pose::sample(GIFT_OFFER, 1., Preset::OpenWave, Preset::Grip).digits,
            Preset::OpenWave.pose().digits
        );
    }

    #[test]
    fn each_action_picks_its_preset_per_hand() {
        use Preset::*;
        let craft = Some(Task::Craft(elnath_core::ItemKind::Pot));
        let idle = Action::default();
        let gather = Action {
            work: Some(Task::Gather),
            ..idle
        };
        let greet = Action {
            social: Some(GREET),
            ..idle
        };
        let load = Some(Held::Bundle);
        let tool = Some(Held::Tool);
        let air = Action {
            flying: true,
            ..idle
        };
        let sprint = Action { run: 1., ..idle };
        for (name, action, carry, expected) in [
            ("idle", idle, None, [Relaxed; 2]),
            ("walk", Action { run: 0.2, ..idle }, None, [Relaxed; 2]),
            ("sprint", sprint, None, [Fist; 2]),
            ("airborne", air, None, [Fist; 2]),
            ("gather", gather, None, [Relaxed, Grip]),
            (
                "craft pot",
                Action {
                    work: craft,
                    ..idle
                },
                None,
                [Precision; 2],
            ),
            (
                "craft blade",
                Action {
                    work: Some(Task::Craft(elnath_core::ItemKind::Blade)),
                    ..idle
                },
                None,
                [Grip; 2],
            ),
            (
                "craft tonic",
                Action {
                    work: Some(Task::Craft(elnath_core::ItemKind::HerbalTonic)),
                    ..idle
                },
                None,
                [Precision; 2],
            ),
            (
                "craft ration",
                Action {
                    work: Some(Task::Craft(elnath_core::ItemKind::WayfarerRation)),
                    ..idle
                },
                None,
                [Precision; 2],
            ),
            ("carry", idle, load, [Bundle; 2]),
            ("sprinting carry", sprint, load, [Bundle; 2]),
            ("carry one piece", idle, tool, [Relaxed, Tool]),
            ("greet", greet, None, [Relaxed, OpenWave]),
            ("greet while carrying", greet, load, [Bundle, OpenWave]),
            ("greet with a piece", greet, tool, [Relaxed, OpenWave]),
            (
                "gift",
                Action {
                    social: Some(Social {
                        offer: true,
                        ..GREET
                    }),
                    ..idle
                },
                load,
                [OpenWave; 2],
            ),
            (
                "dodge",
                Action {
                    dodging: true,
                    ..gather
                },
                load,
                [Fist; 2],
            ),
        ] {
            let mut layer = Layer::default();
            if let Some(held) = carry {
                layer.carry(held);
            }
            layer.advance(&action, STEP_S);
            assert_eq!(layer.presets(&action), expected, "{name}");
        }
        // Speed noise between the two thresholds never reopens the fists.
        let mut layer = Layer::default();
        for (run, fists) in [(0.5, false), (0.7, true), (0.5, true), (0.3, false)] {
            layer.advance(&Action { run, ..idle }, STEP_S);
            assert_eq!(layer.sprint, fists, "{run}");
        }
    }

    #[test]
    fn crossfades_converge_alike_at_any_frame_rate() {
        let dodge = Action {
            dodging: true,
            ..default()
        };
        let fist = Preset::Fist.pose();
        let after = |hz: u32| {
            let mut layer = Layer::default();
            let mut last = layer.tracks[LEFT].pose.gap(&fist);
            for _ in 0..hz / 10 {
                layer.advance(&dodge, 1. / hz as f32);
                let gap = layer.tracks[LEFT].pose.gap(&fist);
                assert!(gap < last && gap > 0., "{hz} Hz must ease without a snap");
                last = gap;
            }
            layer
        };
        let slow = after(30);
        for hz in [60, 120, 240] {
            let fast = after(hz);
            for side in [LEFT, RIGHT] {
                let (a, b) = (&slow.tracks[side], &fast.tracks[side]);
                assert!(a.pose.gap(&b.pose) < 0.01 && (a.weight - b.weight).abs() < 1e-4);
            }
        }
        let mut layer = slow;
        for _ in 0..60 {
            layer.advance(&dodge, STEP_S);
        }
        assert!(layer.tracks.iter().all(|t| t.pose.gap(&fist) < 0.01));
        // A stalled or very long frame lands on the target, never past it.
        layer.advance(&default(), 0.);
        assert!(layer.tracks[LEFT].pose.gap(&fist) < 0.01);
        layer.advance(&default(), 10.);
        assert!(layer.tracks[LEFT].pose.gap(&Preset::Relaxed.pose()) < 0.01);
        assert_eq!(layer.tracks[LEFT].weight, 0.);
    }

    #[test]
    fn one_hand_grips_while_the_other_rests_or_waves() {
        let relaxed = Preset::Relaxed.pose();
        let mut layer = Layer::default();
        for tick in 0..30 {
            let gather = Action {
                work: Some(Task::Gather),
                work_s: tick as f32 * STEP_S,
                ..default()
            };
            layer.advance(&gather, STEP_S);
        }
        let [left, right] = &layer.tracks;
        assert!(left.pose.gap(&relaxed) < 1e-3 && left.weight == 0.);
        assert!(right.pose.digits[1][1] > 60. && right.weight > 0.99);

        layer.carry(Held::Bundle);
        for _ in 0..12 {
            layer.advance(&default(), STEP_S);
        }
        for tick in 1..=18 {
            let greet = Action {
                social: Some(Social {
                    phase: tick as f32 / 40.,
                    ..GREET
                }),
                ..default()
            };
            layer.advance(&greet, STEP_S);
        }
        let [left, right] = &layer.tracks;
        assert!(left.pose.digits[1][1] > 60., "the carried item stays held");
        assert!(right.pose.gap(&Preset::OpenWave.pose()) < 1.);
        assert!(layer.carry.is_some());
    }

    #[test]
    fn a_partial_reach_reverses_and_survives_carry_cancellation() {
        let mut layer = Layer::default();
        layer.carry(Held::Bundle);
        assert!(layer.contact().is_none());
        layer.advance(&default(), SUPPORT_S * 0.5);
        assert!((layer.bundle_weight() - 0.5).abs() < 1e-5);
        assert!(layer.contact().is_none());
        layer.advance(
            &Action {
                striking: true,
                ..default()
            },
            SUPPORT_S * 0.25,
        );
        assert!((0.1..0.2).contains(&layer.bundle_weight()));
        layer.advance(&default(), SUPPORT_S * 0.25);
        assert!((layer.bundle_weight() - 0.5).abs() < 1e-5);
        layer.advance(
            &Action {
                dodging: true,
                ..default()
            },
            STEP_S,
        );
        assert!(layer.carry.is_none() && layer.contact().is_none());
        assert!((0.3..0.5).contains(&layer.bundle_weight()));
        layer.advance(&default(), SUPPORT_S);
        assert_eq!(layer.bundle_weight(), 0.);
    }

    #[test]
    fn contact_uses_the_take_release_and_yields_without_restarting() {
        for held in [Held::Bundle, Held::Tool] {
            let mut layer = Layer::default();
            layer.carry(held);
            layer.advance(
                &Action {
                    walk: 1.,
                    ..default()
                },
                7.9,
            );
            assert_eq!(layer.carry.unwrap().take_s, CARRY_KEPT_S);
            assert_eq!(layer.contact().unwrap().weight, 1.);
            for interruption in [
                Action {
                    striking: true,
                    ..default()
                },
                Action {
                    social: Some(GREET),
                    ..default()
                },
            ] {
                layer.advance(&interruption, 0.);
                assert!(layer.contact().is_none());
            }
            layer.advance(
                &Action {
                    walk: 1.,
                    ..default()
                },
                0.11,
            );
            assert!(layer.carry.unwrap().take_s > CARRY_KEPT_S);
            for (frame, weight) in [(185., 1.), (201., 0.5), (217., 0.)] {
                let dt = CARRY_S * frame / 263. - layer.carry.unwrap().take_s;
                layer.advance(&default(), dt);
                let shown = layer.contact().map_or(0., |c| c.weight);
                assert!((shown - weight).abs() < 1e-5);
            }
            assert!(layer.contact().is_none() && layer.carry.is_some());
            layer.advance(&default(), CARRY_S * 46. / 263. + 1e-6);
            assert!(layer.carry.is_none());
        }
    }

    #[test]
    fn a_walk_keeps_the_load_and_a_stop_puts_it_down() {
        let walk = Action {
            walk: 1.,
            ..default()
        };
        let ticks = |seconds: f32| (seconds / STEP_S) as usize;
        for held in [Held::Bundle, Held::Tool] {
            let closed = held.presets()[RIGHT].pose();
            let mut layer = Layer::default();
            layer.carry(held);
            let mut last = layer.tracks[RIGHT].pose;
            let mut run = |layer: &mut Layer, action: &Action, seconds: f32| {
                for _ in 0..ticks(seconds) {
                    layer.advance(action, STEP_S);
                    let pose = layer.tracks[RIGHT].pose;
                    assert!(pose.gap(&last) < 25., "no finger snaps");
                    last = pose;
                }
            };
            // Long past the length of the standing take.
            run(&mut layer, &walk, CARRY_S * 4.);
            assert!(layer.carry.is_some());
            let hand = &layer.tracks[RIGHT];
            for (now, held) in hand.pose.digits.iter().zip(closed.digits) {
                assert!(now.iter().zip(held).all(|(a, b)| (a - b).abs() < 1.));
            }
            assert!(hand.weight > 0.99);
            let left = layer.tracks[LEFT].weight;
            assert_eq!(left > 0.99, held == Held::Bundle, "{held:?} {left}");
            // Standing still finishes the take and frees both hands.
            run(&mut layer, &default(), CARRY_S - CARRY_KEPT_S + 0.05);
            assert!(layer.carry.is_none());
            run(&mut layer, &default(), 0.5);
            assert!(layer.tracks.iter().all(|t| t.weight == 0.));

            // Nobody carries it for ever, and a dodge drops it at once.
            layer.carry(held);
            run(&mut layer, &walk, CARRY_LONGEST_S + CARRY_S);
            assert!(layer.carry.is_none());
            layer.carry(held);
            let dodge = Action {
                dodging: true,
                ..walk
            };
            layer.advance(&dodge, STEP_S);
            assert!(layer.carry.is_none());
        }
    }

    #[test]
    fn articulated_actions_reach_their_own_shapes_and_release_smoothly() {
        use Preset::*;
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Motion {
            Sprint,
            Wave,
            Offer,
            Carry(Held),
            Tea,
        }
        let mut world = World::new();
        let root = world.spawn_empty().id();
        let ids = spawn_hands(&mut world, root);
        let hands = Hands::bind(&world.entity(root), joint);
        let idle = [Relaxed; 2];
        for (action, target) in [
            (Motion::Sprint, [Fist; 2]),
            (Motion::Wave, [Relaxed, OpenWave]),
            (Motion::Offer, [OpenWave; 2]),
            (Motion::Carry(Held::Bundle), [Bundle; 2]),
            (Motion::Carry(Held::Tool), [Relaxed, Tool]),
            (Motion::Tea, [Saucer, Handle]),
        ] {
            let mut layer = Layer::default();
            let mut last = [[Quat::IDENTITY; 16]; 2];
            for tick in 0..=180 {
                let active = (1..=60).contains(&tick);
                let mut input = Action::default();
                if active {
                    match action {
                        Motion::Sprint => input.run = 1.,
                        Motion::Wave => input.social = Some(GREET),
                        Motion::Offer => {
                            input.social = Some(Social {
                                offer: true,
                                phase: (tick as f32 / 45.).min(1.),
                            })
                        }
                        Motion::Carry(held) => {
                            if tick == 1 {
                                layer.carry(held);
                            }
                            input.walk = 1.;
                        }
                        Motion::Tea => {}
                    }
                }
                layer.advance(&input, STEP_S);
                // Tea enters blend_hands as a separate overlay from the arm IK.
                let tea = (action == Motion::Tea).then(|| {
                    let weight = smooth(tick.min(90 - tick) as f32 / 30.);
                    Tea {
                        weight,
                        grip: weight,
                        wrists: [turn(Vec3::X, 0.2), turn(Vec3::Y, -0.3)],
                    }
                });
                let mut count = 0;
                hands.blend_hands(&layer, None, [None; 2], tea, |id, pose| {
                    let (side, slot) = (count / 16, count % 16);
                    count += 1;
                    assert_eq!(id, ids[side][slot]);
                    let q = pose(Quat::IDENTITY);
                    assert!(q.is_finite() && q.is_normalized());
                    // The largest step is the 80-degree fist closure damped
                    // over one 60 Hz tick (~23 degrees). Include release.
                    let step = q.angle_between(last[side][slot]).to_degrees();
                    assert!(
                        tick == 0 || step < 25.,
                        "{action:?} {tick} {side} {slot}: {step}"
                    );
                    last[side][slot] = q;
                    let expected = match tick {
                        0 | 180 => idle,
                        20 if action == Motion::Offer => [Grip; 2],
                        60 => target,
                        _ => return,
                    };
                    if slot != 0 {
                        let want = expected[side].pose().joint_delta(slot, [1., -1.][side]);
                        assert!(
                            q.dot(want).abs() > 0.99999,
                            "{action:?} {tick} {side} {slot}"
                        );
                    } else if tick == 180 {
                        assert_eq!(q, Quat::IDENTITY, "{action:?} {side}");
                    }
                });
                assert_eq!(count, 32);
            }
        }
    }

    // A full two-handed rig whose fingers are already curled by `bend` degrees
    // at each knuckle and middle joint in the bind pose, on palms that are
    // tilted `up` degrees (left, right).
    fn curled_rig(bend: f32, up: [f32; 2]) -> (Hands, [[Entity; 16]; 2]) {
        let mut world = World::new();
        let root = world.spawn_empty().id();
        let ids = spawn_hands(&mut world, root);
        let hands = Hands::bind(&world.entity(root), |entity| {
            let side = usize::from(ids[1].contains(&entity));
            let slot = ids[side].iter().position(|&id| id == entity).unwrap();
            let mut out = joint(entity)?;
            let sign = [1., -1.][side];
            if (1..=12).contains(&slot) {
                let link = (slot - 1) % 3;
                if link == 0 {
                    // Knuckles fan out sideways from a wrist at the origin.
                    let (sin, cos) = up[side].to_radians().sin_cos();
                    let spread = 0.02 * (1. - ((slot - 1) / 3) as f32);
                    out.model.translation = Vec3::new(sign * cos * 0.08, sin * 0.08, spread);
                } else {
                    // The bone that ends here runs down by the bends before it.
                    let down = (bend * link as f32 - up[side]).to_radians();
                    out.rest.translation = Vec3::new(sign * down.cos(), -down.sin(), 0.) * 0.03;
                }
            }
            Some(out)
        });
        (hands, ids)
    }

    // Flexion of a finger delta in degrees on either hand.
    fn flexion(delta: Quat, side: usize) -> f32 {
        let along = delta * ([1., -1.][side] * Vec3::X);
        (-along.y)
            .atan2(along.xz().length() * (along.x * [1., -1.][side]).signum())
            .to_degrees()
    }

    #[test]
    fn a_curled_bind_pose_counts_toward_the_joint_limits() {
        for bend in [-20., 0., 10., 30.] {
            let (hands, ids) = curled_rig(bend, [0.; 2]);
            for link in &hands.links {
                let measured = (1..=12).contains(&link.slot) && (link.slot - 1) % 3 != 2;
                let expected = if measured { bend } else { 0. };
                assert!((link.bend - expected).abs() < 1e-3, "{bend}: {}", link.slot);
            }
            for preset in PRESETS {
                for weight in [-1., 0., 0.5, 1., 2., f32::NAN, f32::INFINITY] {
                    let mut layer = Layer::default();
                    for track in &mut layer.tracks {
                        *track = Track {
                            pose: preset.pose(),
                            weight,
                        };
                    }
                    // A clip that owns its fingers, so only the action weight
                    // counts.
                    let clip = Quat::from_rotation_y(0.4);
                    let mut seen = 0;
                    hands.blend_hands(&layer, None, [None; 2], None, |id, pose| {
                        let side = usize::from(ids[1].contains(&id));
                        let slot = ids[side].iter().position(|&i| i == id).unwrap();
                        let got = pose(clip);
                        seen += 1;
                        assert!(got.is_normalized());
                        if slot == 0 {
                            return;
                        }
                        if weight.is_nan() || weight <= 0. {
                            assert_eq!(got, clip, "{preset:?} {weight}");
                        } else if weight >= 1. && (1..=12).contains(&slot) {
                            let link = (slot - 1) % 3;
                            let [low, high] = FINGER_LIMITS[link];
                            let built_in = if link == 2 { 0. } else { bend };
                            // Spread turns about another axis and keeps flexion.
                            let total = flexion(got, side) + built_in;
                            assert!(
                                total >= low - 0.05 && total <= high + 0.05,
                                "{preset:?} bend {bend} slot {slot}: {total}"
                            );
                        }
                    });
                    assert_eq!(seen, 32);
                }
                // A half weight lies between the clip and the full grip.
                let (from, to) = (Preset::Relaxed.pose(), preset.pose());
                for slot in 0..16 {
                    let half = from
                        .bounded_delta(slot, 1., bend)
                        .slerp(to.bounded_delta(slot, 1., bend), 0.5);
                    assert!(half.is_normalized());
                }
            }
        }
        // A bone layout that is not a curled finger is ignored.
        let (hands, _) = curled_rig(120., [0.; 2]);
        assert!(hands.links.iter().all(|l| l.bend == 0.));
    }

    #[test]
    fn a_tilted_palm_is_not_counted_as_finger_curl() {
        let mut layer = Layer::default();
        for track in &mut layer.tracks {
            *track = Track {
                pose: Preset::Fist.pose(),
                weight: 1.,
            };
        }
        // Upward and downward tilts, each on both hands.
        for up in [[20., 20.], [-20., -20.], [20., -20.], [-20., 20.]] {
            let (hands, ids) = curled_rig(30., up);
            for link in &hands.links {
                if (1..=12).contains(&link.slot) && (link.slot - 1) % 3 != 2 {
                    let at = (link.side, link.slot);
                    assert!(
                        (link.bend - 30.).abs() < 1e-3,
                        "{up:?} {at:?}: {}",
                        link.bend
                    );
                }
            }
            let mut knuckles = 0;
            hands.blend_hands(&layer, None, [None; 2], None, |id, pose| {
                let side = usize::from(ids[1].contains(&id));
                let slot = ids[side].iter().position(|&i| i == id).unwrap();
                if [1, 4, 7, 10].contains(&slot) {
                    knuckles += 1;
                    // The fist closes up to the limit and never past it.
                    let total = flexion(pose(Quat::IDENTITY), side) + 30.;
                    assert!(
                        (total - FINGER_LIMITS[0][1]).abs() < 0.1,
                        "{up:?} side {side} slot {slot}: {total}"
                    );
                }
            });
            assert_eq!(knuckles, 8);
        }
    }

    #[test]
    fn corrupt_time_and_phase_never_stick_in_the_hands() {
        let craft = Action {
            work: Some(Task::Craft(elnath_core::ItemKind::Pot)),
            work_s: f32::NAN,
            ..default()
        };
        let mut layer = Layer::default();
        layer.advance(&craft, STEP_S);
        layer.carry(Held::Bundle);
        for dt in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.] {
            layer.advance(&Action::default(), dt);
        }
        layer.advance(
            &Action {
                social: Some(Social {
                    offer: true,
                    phase: f32::NAN,
                }),
                ..default()
            },
            STEP_S,
        );
        assert!(layer.support.is_finite());
        for track in &layer.tracks {
            assert!(track.weight.is_finite() && track.pose.wrist.is_finite());
            assert!(
                track
                    .pose
                    .digits
                    .as_flattened()
                    .iter()
                    .all(|a| a.is_finite())
            );
        }
    }

    #[test]
    fn hands_never_allocate() {
        let mut world = World::new();
        let [wrist, finger] = [(); 2].map(|_| world.spawn_empty().id());
        let root = world
            .spawn((
                RightHandBoneEntity(wrist),
                RightIndexProximalBoneEntity(finger),
            ))
            .id();
        let hands = Hands::bind(&world.entity(root), joint);
        let mut layer = Layer::default();
        let wave = [None, Some((0.5, Quat::from_rotation_y(0.3)))];
        let count = crate::heap::allocs(|| {
            for tick in 0..300 {
                if tick % 100 == 0 {
                    layer.carry(Held::Bundle);
                }
                let action = Action {
                    walk: f32::from(tick % 100 < 50),
                    social: (tick % 70 < 20).then_some(GREET),
                    ..default()
                };
                layer.advance(&action, STEP_S);
                hands.blend_hands(
                    &layer,
                    None,
                    wave,
                    Some(Tea {
                        weight: 0.5,
                        grip: 0.5,
                        wrists: [Quat::IDENTITY; 2],
                    }),
                    |_, pose| {
                        std::hint::black_box(pose(Quat::IDENTITY));
                    },
                );
            }
        });
        assert_eq!(count, 0);
    }

    #[test]
    fn a_gesture_turns_only_the_wrist_of_its_own_arm() {
        let mut world = World::new();
        let [left, right, finger] = [(); 3].map(|_| world.spawn_empty().id());
        let root = world
            .spawn((
                LeftHandBoneEntity(left),
                RightHandBoneEntity(right),
                RightIndexProximalBoneEntity(finger),
            ))
            .id();
        let hands = Hands::bind(&world.entity(root), joint);
        let turn = Quat::from_rotation_y(0.6);
        let sample = |weight: f32| {
            let mut out = Vec::new();
            let wrists = [None, Some((weight, turn))];
            hands.blend_hands(&Layer::default(), None, wrists, None, |_, pose| {
                out.push(pose(Quat::IDENTITY));
            });
            out
        };
        let (none, half, full) = (sample(0.), sample(0.5), sample(1.));
        assert_eq!(none[1], Quat::IDENTITY);
        assert!((half[1].angle_between(Quat::IDENTITY) - 0.3).abs() < 1e-3);
        assert!(full[1].angle_between(turn) < 1e-3);
        assert_eq!((none[0], none[2]), (full[0], full[2]));
    }

    #[test]
    fn explicit_grips_keep_their_hands_from_speech() {
        use elnath_core::ItemKind::{Blade, Pot};
        let layer = Layer::default();
        let idle = Action::default();
        assert_eq!(layer.free_hands(&idle, false), [true; 2]);
        // Cup and saucer.
        assert_eq!(layer.free_hands(&idle, true), [false; 2]);
        // Precision and power grips, gathering, a strike, a guard and a dodge.
        for action in [
            Action {
                work: Some(Task::Craft(Pot)),
                ..idle
            },
            Action {
                work: Some(Task::Craft(Blade)),
                ..idle
            },
            Action {
                work: Some(Task::Gather),
                ..idle
            },
            Action {
                striking: true,
                ..idle
            },
            Action {
                guarding: true,
                ..idle
            },
            Action {
                dodging: true,
                ..idle
            },
        ] {
            assert_eq!(layer.free_hands(&action, false), [false; 2]);
        }
        // A tool takes the right hand only, a bundle both.
        for (held, free) in [(Held::Tool, [true, false]), (Held::Bundle, [false; 2])] {
            let mut layer = Layer::default();
            layer.carry(held);
            assert_eq!(layer.free_hands(&idle, false), free, "{held:?}");
        }
        let wave = Action {
            social: Some(Social {
                offer: false,
                phase: 0.5,
            }),
            ..idle
        };
        assert_eq!(layer.free_hands(&wave, false), [true, false]);
    }

    #[test]
    fn speech_shapes_bound_joints_of_its_own_hand_only() {
        use crate::ajian_gestures::conversational_hands::{plan, sample};
        let mut world = World::new();
        let [left, wrist, finger] = [(); 3].map(|_| world.spawn_empty().id());
        // A rig with no left fingers and only one on the right.
        let root = world
            .spawn((
                LeftHandBoneEntity(left),
                RightHandBoneEntity(wrist),
                RightIndexProximalBoneEntity(finger),
            ))
            .id();
        let hands = Hands::bind(&world.entity(root), joint);
        let stroke = plan("Welcome to the valley!").strokes()[0];
        let speech = sample(&stroke, 1, 0.7);
        let moved = |speech| {
            let mut out = Vec::new();
            hands.blend_speech(speech, |id, pose| out.push((id, pose(Quat::IDENTITY))));
            out
        };
        let shaped = moved(speech);
        assert_eq!(
            shaped.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            [wrist, finger]
        );
        assert!(
            shaped
                .iter()
                .all(|(_, q)| q.is_finite() && q.is_normalized())
        );
        assert!(moved([None; 2]).is_empty());
        let faded = speech.map(|hand| hand.map(|h| h.faded(0.)));
        assert!(moved(faded).iter().all(|(_, q)| *q == Quat::IDENTITY));
        // No finger or hand bones at all.
        let bare = world.spawn_empty().id();
        Hands::bind(&world.entity(bare), joint)
            .blend_speech(speech, |_, _| panic!("an unbound joint was posed"));
    }

    #[test]
    fn missing_bones_are_skipped_and_full_chains_all_move() {
        let mut fist = Layer::default();
        let dodge = Action {
            dodging: true,
            ..default()
        };
        fist.advance(&dodge, 1.);
        let posed = |world: &World, root: Entity| {
            let mut seen = Vec::new();
            Hands::bind(&world.entity(root), joint).blend_hands(
                &fist,
                None,
                [None; 2],
                None,
                |id, pose| {
                    let bone = pose(Quat::IDENTITY);
                    assert!(bone.is_normalized());
                    seen.push((id, bone));
                },
            );
            seen
        };
        let mut world = World::new();
        let bare = world.spawn_empty().id();
        assert!(posed(&world, bare).is_empty());

        // A mitten and a hand that lacks its middle link and its wrist.
        let [wrist, tip] = [(); 2].map(|_| world.spawn_empty().id());
        let partial = world
            .spawn((LeftHandBoneEntity(wrist), RightIndexDistalBoneEntity(tip)))
            .id();
        let seen = posed(&world, partial);
        assert_eq!(seen.iter().map(|s| s.0).collect::<Vec<_>>(), [wrist, tip]);
        // The lone tip bends by its own angle, not by the missing link's.
        let bend = seen[1].1.angle_between(Quat::IDENTITY).to_degrees();
        assert!((bend - 60.).abs() < 0.1, "{bend}");

        // A role naming an entity that is not a bone binds nothing.
        assert!(
            Hands::bind(&world.entity(partial), |_| None)
                .links
                .is_empty()
        );

        let full = world.spawn_empty().id();
        let expected = spawn_hands(&mut world, full);
        let seen = posed(&world, full);
        assert_eq!(
            seen.iter().map(|s| s.0).collect::<Vec<_>>(),
            expected.as_flattened()
        );
        assert!(
            seen.iter()
                .all(|s| s.1.angle_between(Quat::IDENTITY) > 0.05)
        );
    }

    #[test]
    fn idle_fills_only_the_fingers_a_clip_leaves_alone() {
        let mut world = World::new();
        let [wrist, finger] = [(); 2].map(|_| world.spawn_empty().id());
        let root = world
            .spawn((
                LeftHandBoneEntity(wrist),
                LeftIndexProximalBoneEntity(finger),
            ))
            .id();
        let hands = Hands::bind(&world.entity(root), joint);
        let authored = Quat::from_rotation_z(-0.4);
        let sample = |layer: &Layer, clip: Quat| {
            let mut out = Vec::new();
            hands.blend_hands(layer, None, [None; 2], None, |_, pose| out.push(pose(clip)));
            out
        };
        let idle = Layer::default();
        assert_eq!(sample(&idle, authored), [authored; 2]);
        let rest = sample(&idle, Quat::IDENTITY);
        assert_eq!(rest[0], Quat::IDENTITY);
        assert!((rest[1].angle_between(Quat::IDENTITY).to_degrees() - 12.).abs() < 0.5);
        // The handover is gradual as a clip starts to move the finger.
        let weights = [0., 0.05, 0.1, 0.15]
            .map(|a| digit_weight(0., Quat::from_rotation_z(a), Quat::IDENTITY));
        assert!(weights.windows(2).all(|w| w[0] > w[1]) && weights[3] < 1e-3);
        // An action overrides authored fingers, and a corrupt clip is left alone.
        assert_eq!(digit_weight(1., authored, Quat::IDENTITY), 1.);
        let corrupt = Quat::from_xyzw(0., 0., 0., 0.);
        assert_eq!(sample(&idle, corrupt), [corrupt; 2]);
    }

    #[test]
    fn carry_extends_both_wrists_through_contact_and_relaxes_without_flexion() {
        for preset in [Preset::Tool, Preset::Bundle] {
            for frame in 0..=263 {
                let pose = Pose::sample(CARRY_HOLD, frame as f32 / 263., Preset::Relaxed, preset);
                assert!((-12.0..=0.).contains(&pose.wrist));
                if (65..=185).contains(&frame) {
                    assert_eq!(pose.wrist, -12.);
                    for sign in [-1., 1.] {
                        let palm = pose.joint_delta(0, sign) * (sign * Vec3::X);
                        assert!((palm.y - 12_f32.to_radians().sin()).abs() < 1e-6);
                    }
                }
            }
        }
    }

    #[test]
    fn power_grip_uses_physiological_dorsiflexion() {
        let grip = Preset::Grip.pose();
        assert_eq!(grip.wrist, POWER_GRIP_WRIST_DEG);
        assert!(
            grip.wrist < 0.,
            "power grip must extend (dorsiflex), not collapse palmarly"
        );
        assert!((grip.wrist - (-12.)).abs() < 1e-6);

        // Verify left/right wrist quaternions reflect -12 deg dorsiflexion cleanly.
        let left_wrist = grip.joint_delta(0, 1.);
        let right_wrist = grip.joint_delta(0, -1.);
        let expected_rad = 12_f32.to_radians();
        assert!((left_wrist.angle_between(Quat::IDENTITY) - expected_rad).abs() < 1e-5);
        assert!((right_wrist.angle_between(Quat::IDENTITY) - expected_rad).abs() < 1e-5);
        // Left hand points along +X; dorsiflexion (+Z rotation) lifts the fingers toward +Y.
        let left_palm_dir = left_wrist * Vec3::X;
        assert!(
            left_palm_dir.y > 0.15,
            "left wrist must dorsiflex upward: {left_palm_dir}"
        );

        // Heavy-tool crafting target maintains -12 deg dorsiflexion across the cycle.
        let layer = Layer::default();
        for work_s in [0.05, 0.25, 0.5, 0.75] {
            let craft_blade = Action {
                work: Some(Task::Craft(elnath_core::ItemKind::Blade)),
                work_s,
                ..default()
            };
            let target = layer.target(Preset::Grip, &craft_blade);
            assert_eq!(target.wrist, POWER_GRIP_WRIST_DEG, "work_s={work_s}");
        }
    }

    #[test]
    fn napier_precision_dispatch_and_ulnar_cascade() {
        use elnath_core::ItemKind::*;
        for delicate in [HerbalTonic, WayfarerRation, Pot, TeaLeaf] {
            assert_eq!(grip_for_item(delicate), Preset::Precision, "{delicate:?}");
            let layer = Layer::default();
            let craft = Action {
                work: Some(Task::Craft(delicate)),
                ..default()
            };
            assert_eq!(layer.presets(&craft), [Preset::Precision; 2]);
        }
        for heavy in [Blade, Reed, Clay, Ore] {
            assert_eq!(grip_for_item(heavy), Preset::Grip, "{heavy:?}");
            let layer = Layer::default();
            let craft = Action {
                work: Some(Task::Craft(heavy)),
                ..default()
            };
            assert_eq!(layer.presets(&craft), [Preset::Grip; 2]);
        }

        // Precision pinch curls index most and cascades progressively looser toward pinky.
        let curl = |p: Preset, d: usize| p.pose().digits[d][..3].iter().sum::<f32>();
        let precision = Preset::Precision;
        assert!(precision.pose().wrist < 0.);
        assert!(curl(precision, 0) > curl(precision, 1));
        assert!(curl(precision, 1) > curl(precision, 2));
        assert!(curl(precision, 2) > curl(precision, 3));
        assert!(curl(precision, 3) < curl(Preset::Grip, 3) - 100.);
    }

    #[test]
    fn craft_pinch_repeats_without_wrist_kick() {
        use elnath_core::ItemKind::{Blade, TeaLeaf};
        let layer = Layer::default();
        for (item, expected) in [(TeaLeaf, Preset::Precision), (Blade, Preset::Grip)] {
            let craft = |work_s| Action {
                work: Some(Task::Craft(item)),
                work_s,
                ..default()
            };
            let presets = layer.presets(&craft(0.));
            assert_eq!(presets, [expected; 2], "{item:?}");
            let preset = presets[0];
            let wrist = preset.pose().wrist;
            for k in 0..16_u8 {
                let t = f32::from(k) / 32.;
                let first = layer.target(preset, &craft(t));
                let second = layer.target(preset, &craft(t + 0.5));
                assert_eq!(first.wrist, wrist, "{item:?} t={t}");
                assert_eq!(second.wrist, wrist, "{item:?} t={}", t + 0.5);
                let angles = first.digits.as_flattened().iter();
                for (i, (a, b)) in angles.zip(second.digits.as_flattened()).enumerate() {
                    assert!(
                        (a - b).abs() <= 1e-4,
                        "{item:?} t={t} digit={} angle={}: {a} != {b}",
                        i / 4,
                        i % 4
                    );
                }
            }
            let index_curl = |t| {
                layer.target(preset, &craft(t)).digits[0][..3]
                    .iter()
                    .sum::<f32>()
            };
            let (open, closed) = (index_curl(0.), index_curl(0.25));
            assert!(closed > open, "{item:?} frozen pinch: {open} -> {closed}");
        }
    }

    #[test]
    fn offer_fingers_open_before_the_wrist_settles() {
        let layer = Layer::default();
        for (frame, wrist, index, thumb) in [
            (112.0, -17.0, 55.0, 6.0),
            (122.25, -16.21875, 45.78125, 2.25),
            (132.5, -14.5, 25.5, -6.0),
            (142.75, -12.78125, 5.21875, -14.25),
            (153.0, -12.0, -4.0, -18.0),
            (167.75, -10.125, -4.0, -18.0),
        ] {
            let action = Action {
                social: Some(Social {
                    offer: true,
                    phase: frame / 212.0,
                }),
                ..Action::default()
            };
            let presets = layer.presets(&action);
            assert_eq!(presets, [Preset::OpenWave; 2], "frame {frame}");
            for (side, preset) in presets.into_iter().enumerate() {
                let pose = layer.target(preset, &action);
                for (name, actual, expected) in [
                    ("wrist", pose.wrist, wrist),
                    ("digits[0][0]", pose.digits[0][0], index),
                    ("digits[4][3]", pose.digits[4][3], thumb),
                ] {
                    let actual: f32 = actual;
                    assert!(
                        (actual - expected).abs() <= 1e-4,
                        "frame {frame} side {side} {name}: {actual} != {expected}"
                    );
                }
            }
        }
    }
}
