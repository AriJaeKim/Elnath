//! Coordinated full-body gestures, ported from Ajian Motion `movement/compose.py`
//! (MIT, see NOTICE). A pure function of [`GestureState`]: it reads no clock,
//! journal or simulation state and never allocates.
//!
//! Upstream has +X toward the actor's right, the mirror image of VRM 1.0 model
//! space. Unsided Y and Z rotations change sign here. Sided ones keep theirs,
//! because the side's own sign flips too. Side 0 is the left, as in `locomotion`.

use bevy::math::{Mat3, Quat, Vec3};

/// Hand gestures for speech, laid over one arm at a time.
#[path = "conversational_hands.rs"]
pub(crate) mod conversational_hands;

/// Share of the phase kept free for lagged joints to finish in.
const LAG: f32 = 0.12;
/// Each gesture fades over the clip in this many seconds at both ends.
const HANDOVER_S: f32 = 0.22;
/// Shorter or longer takes are clamped. The minimum bounds joint speed.
const DURATION_S: [f32; 2] = [1.8, 12.];

/// Sightline limits in degrees: yaw to either side, then pitch up and down.
const YAW_DEG: f32 = 60.;
const PITCH_DEG: [f32; 2] = [-20., 35.];

/// Joint blend from pelvis to chest, and from chest to head.
const SPINE_MIX: f32 = 0.54;
const NECK_MIX: f32 = 0.48;

/// Turn: share of the sightline yaw each segment takes, and its start.
/// The pelvis leads, then the chest, then the head.
const TURN_PELVIS: [f32; 2] = [0.28, 0.];
const TURN_CHEST: [f32; 2] = [0.6, 0.05];
const TURN_HEAD: [f32; 2] = [1., 0.1];
const TURN_RAMP: f32 = 0.34;
/// Look: the head leads and the body follows, the order of upstream `look`.
const LOOK_HEAD: [f32; 2] = [1., 0.];
const LOOK_CHEST: [f32; 2] = [0.34, 0.072];
const LOOK_PELVIS: [f32; 2] = [0.1, 0.1];
const LOOK_RAMP: f32 = 0.36;
const LOOK_CHEST_PITCH: f32 = 0.2;

/// Weight transfer at full amount, in leg lengths.
const SHIFT_LEGS: f32 = 0.075;
const WAVE_SHIFT: f32 = 0.6;
/// The planted hip rises and the shoulders tilt back, in degrees at full shift.
const SHIFT_PELVIS_DEG: f32 = 4.5;
const SHIFT_CHEST_DEG: f32 = -2.5;
const SHIFT_RAMP: f32 = 0.31;

/// Bow at full amount, in degrees, and the pelvis share of the hinge.
const BOW_DEG: f32 = 36.;
const BOW_HINGE: f32 = 0.55;
const BOW_HEAD_DIP_DEG: f32 = 8.;
const BOW_RAMP: f32 = 0.38;
/// Hips move back and down against the trunk, in leg lengths at full amount.
const BOW_BACK_LEGS: f32 = 0.13;
const BOW_DROP_LEGS: f32 = 0.014;

/// Crouch at full amount, in leg lengths.
const CROUCH_LEGS: f32 = 0.2;
const CROUCH_BACK: f32 = 0.42;
/// Trunk pitch in degrees at full crouch, then the lean back under the load.
const CROUCH_PELVIS_DEG: f32 = 14.;
const CROUCH_CHEST_DEG: f32 = 26.;
const CROUCH_HEAD_DEG: f32 = 12.;
const OFFER_LEAN_DEG: f32 = -4.;
const OFFER_BACK_LEGS: f32 = 0.025;
/// Share of the way each palm turns toward its held orientation late in the
/// offer lift, then the phase and length of that correction's rise and fall.
/// It is gone before the hold, which starts at 0.66.
const OFFER_STEADY: f32 = 0.4;
const OFFER_STEADY_IN: [f32; 2] = [0.46, 0.1];
const OFFER_STEADY_OUT: [f32; 2] = [0.62, 0.04];

/// Seconds to raise or lower the waving arm, and its longest share.
const WAVE_RAISE_S: f32 = 0.8;
const WAVE_RAISE_MAX: f32 = 0.4;
const WAVE_CYCLES: f32 = 2.;
/// The palm trails the forearm by this much of a cycle.
const WAVE_PALM_LAG: f32 = 0.067;

/// Margin that keeps knees off full extension, and the rounding of the hip
/// ceiling, in leg lengths.
const KNEE_MARGIN_LEGS: f32 = 0.0017;
const CEILING_LEGS: f32 = 0.002;
/// Knees point forward and slightly out, more so in a crouch.
const KNEE_OUT: f32 = 0.12;
const KNEE_OUT_CROUCH: f32 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GestureKind {
    /// Turn toward the sightline and wave with the hand on `side`.
    TurnWave,
    Bow,
    /// Rest on the leg on `side` while the head and chest follow the sightline.
    WeightShiftLook,
    /// Crouch and reach, then raise both hands and offer.
    TwoHandOffer,
}

impl GestureKind {
    #[cfg(test)]
    pub(crate) const ALL: [Self; 4] = [
        Self::TurnWave,
        Self::Bow,
        Self::WeightShiftLook,
        Self::TwoHandOffer,
    ];

    fn duration_s(self) -> f32 {
        match self {
            Self::TurnWave | Self::Bow => 3.2,
            Self::WeightShiftLook => 4.,
            Self::TwoHandOffer => 3.6,
        }
    }
}

/// Leg proportions of the rig in metres, measured in its rest pose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Legs {
    pub(crate) thigh_m: f32,
    pub(crate) shin_m: f32,
    /// Left thigh joint relative to the hips bone. The right one mirrors it.
    pub(crate) hip_m: Vec3,
}

impl Default for Legs {
    fn default() -> Self {
        Self {
            thigh_m: 0.4,
            shin_m: 0.4,
            hip_m: Vec3::new(0.085, -0.05, 0.),
        }
    }
}

/// Everything a pose depends on. Out-of-range fields are clamped and
/// non-finite ones replaced, so any value is safe to sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GestureState {
    pub(crate) kind: GestureKind,
    /// 0 to 1 over the whole gesture. Both ends are the neutral stand.
    pub(crate) phase: f32,
    pub(crate) duration_s: f32,
    /// 0 for the left waving hand or planted leg, 1 for the right.
    pub(crate) side: usize,
    /// 0 to 1, from barely visible to the full range.
    pub(crate) amount: f32,
    /// Sightline in degrees. Positive yaw is to the actor's left, positive
    /// pitch is down.
    pub(crate) yaw_deg: f32,
    pub(crate) pitch_deg: f32,
    pub(crate) legs: Legs,
}

impl GestureState {
    pub(crate) fn new(kind: GestureKind, side: usize) -> Self {
        let yaw_deg = match kind {
            GestureKind::TurnWave => 35.,
            GestureKind::WeightShiftLook => 28.,
            GestureKind::Bow | GestureKind::TwoHandOffer => 0.,
        };
        Self {
            kind,
            phase: 0.,
            duration_s: kind.duration_s(),
            side,
            amount: 0.75,
            yaw_deg: sign(side) * yaw_deg,
            pitch_deg: 0.,
            legs: Legs::default(),
        }
    }

    /// Moves the phase by presentation time. Returns whether the gesture runs on.
    pub(crate) fn advance(&mut self, dt_s: f32) -> bool {
        let state = self.sanitized();
        self.phase = (state.phase + within(dt_s, 0., 0., 1.) / state.duration_s).min(1.);
        self.phase < 1.
    }

    fn sanitized(self) -> Self {
        let rest = Self::new(self.kind, self.side);
        let legs = Legs::default();
        Self {
            kind: self.kind,
            phase: within(self.phase, 0., 0., 1.),
            duration_s: within(
                self.duration_s,
                rest.duration_s,
                DURATION_S[0],
                DURATION_S[1],
            ),
            side: self.side.min(1),
            amount: within(self.amount, rest.amount, 0., 1.),
            yaw_deg: within(self.yaw_deg, 0., -YAW_DEG, YAW_DEG),
            pitch_deg: within(self.pitch_deg, 0., PITCH_DEG[0], PITCH_DEG[1]),
            legs: Legs {
                thigh_m: within(self.legs.thigh_m, legs.thigh_m, 0.1, 1.),
                shin_m: within(self.legs.shin_m, legs.shin_m, 0.1, 1.),
                hip_m: Vec3::new(
                    within(self.legs.hip_m.x, legs.hip_m.x, 0., 0.3),
                    within(self.legs.hip_m.y, legs.hip_m.y, -0.3, 0.1),
                    within(self.legs.hip_m.z, legs.hip_m.z, -0.1, 0.1),
                ),
            },
        }
    }
}

/// VRM humanoid bones in parent-first order. Sided bones take 0 for the left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bone {
    Hips,
    Spine,
    Chest,
    Neck,
    Head,
    Shoulder(usize),
    UpperArm(usize),
    LowerArm(usize),
    Hand(usize),
    UpperLeg(usize),
    LowerLeg(usize),
    Foot(usize),
}

const BONES: usize = 19;

impl Bone {
    fn index(self) -> usize {
        let sided = |first: usize, side: usize| first + 7 * side.min(1);
        match self {
            Self::Hips => 0,
            Self::Spine => 1,
            Self::Chest => 2,
            Self::Neck => 3,
            Self::Head => 4,
            Self::Shoulder(side) => sided(5, side),
            Self::UpperArm(side) => sided(6, side),
            Self::LowerArm(side) => sided(7, side),
            Self::Hand(side) => sided(8, side),
            Self::UpperLeg(side) => sided(9, side),
            Self::LowerLeg(side) => sided(10, side),
            Self::Foot(side) => sided(11, side),
        }
    }
}

/// One sampled pose. `turns` hold each bone's rotation from the VRM T-pose
/// relative to its parent, in model axes: the delta `locomotion::Joint::rotated`
/// takes. A rig without an optional bone multiplies that turn into its children.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GesturePose {
    /// Hips offset from rest in model metres. The soles stay planted.
    pub(crate) root_m: Vec3,
    /// How far the gesture crouches of its own accord, in model metres. The rest
    /// of `root_m.y` is what the planted legs need.
    pub(crate) drop_m: f32,
    turns: [Quat; BONES],
    /// Blend over the sampled clip, 0 at both ends.
    pub(crate) weight: f32,
}

impl GesturePose {
    pub(crate) fn turn(&self, bone: Bone) -> Quat {
        self.turns[bone.index()]
    }

    fn set(&mut self, bone: Bone, turn: Quat) {
        // Only a broken input gets here non-finite. Rest is the safe answer.
        self.turns[bone.index()] = if turn.is_finite() {
            turn.normalize()
        } else {
            Quat::IDENTITY
        };
    }
}

/// Trunk angles in degrees and the arms, before the legs are solved. All
/// orientations are in model space, so a leaning trunk does not carry the arms.
struct Body {
    root_m: Vec3,
    pelvis_deg: Vec3,
    chest_deg: Vec3,
    head_deg: Vec3,
    /// Raise and protraction of each shoulder, 0 to 1.
    shrug: [f32; 2],
    arms: [Arm; 2],
    crouch: f32,
}

/// One arm as anatomical angles, so a blend cannot bend the elbow backward.
#[derive(Clone, Copy)]
struct Arm {
    upper: Quat,
    /// Elbow flexion in radians.
    flex: f32,
    /// Forearm rotation in radians, shared by forearm and wrist. Negative
    /// turns the palm up.
    twist: f32,
    /// Wrist rotation after the twist.
    wrist: Quat,
}

/// Arm angles in degrees from hanging straight down.
#[derive(Clone, Copy)]
struct Reach {
    lift: f32,
    spread: f32,
    /// Turns the elbow crease inward.
    inward: f32,
    flex: f32,
    twist: f32,
    extend: f32,
}

const HANG: Reach = Reach {
    lift: 0.,
    spread: 13.,
    inward: 8.,
    flex: 12.,
    twist: 0.,
    extend: 0.,
};
/// Hands meet in front of the thighs.
const BOW_ARMS: Reach = Reach {
    lift: 7.,
    spread: 9.,
    inward: 44.,
    flex: 34.,
    twist: 10.,
    extend: -6.,
};
const LOW_REACH: Reach = Reach {
    lift: 34.,
    spread: 9.,
    inward: 6.,
    flex: 20.,
    twist: -45.,
    extend: 4.,
};
const OFFER: Reach = Reach {
    lift: 44.,
    spread: 8.,
    inward: 6.,
    flex: 56.,
    twist: -72.,
    extend: 8.,
};

impl Reach {
    fn mix(self, to: Self, w: f32) -> Self {
        let mix = |a: f32, b: f32| a + (b - a) * w;
        Self {
            lift: mix(self.lift, to.lift),
            spread: mix(self.spread, to.spread),
            inward: mix(self.inward, to.inward),
            flex: mix(self.flex, to.flex),
            twist: mix(self.twist, to.twist),
            extend: mix(self.extend, to.extend),
        }
    }

    fn arm(self, side: usize, yaw_deg: f32) -> Arm {
        let s = sign(side);
        Arm {
            upper: orient(Vec3::new(-self.lift, yaw_deg, 0.))
                * Quat::from_rotation_z(-s * (90. - self.spread).to_radians())
                * Quat::from_rotation_x(self.inward.to_radians()),
            flex: self.flex.to_radians(),
            twist: self.twist.to_radians(),
            wrist: Quat::from_rotation_z(s * self.extend.to_radians()),
        }
    }
}

impl Arm {
    /// Model-space orientation of the palm. The shoulder and the trunk drop
    /// out because `upper` is already in model space.
    fn palm(self, side: usize) -> Quat {
        self.upper * elbow(sign(side), self.flex) * Quat::from_rotation_x(self.twist) * self.wrist
    }

    /// Turns the wrist alone by `share` of the way to the palm of `held`.
    fn steady(self, side: usize, held: Self, share: f32) -> Self {
        let wrist = self.wrist * self.palm(side).inverse() * held.palm(side);
        Self {
            wrist: self.wrist.slerp(wrist, share),
            ..self
        }
    }

    /// The raised arm of upstream `wave`. `beat` and `palm_beat` are the
    /// forearm and palm swings from -1 to 1.
    fn wave(side: usize, yaw_deg: f32, size: f32, beat: f32, palm_beat: f32) -> Self {
        let s = sign(side);
        // Elevation runs from straight down through forward to straight up.
        let toward = |elevation: f32, out: f32| {
            let (up, across) = (elevation.to_radians().sin_cos(), out.to_radians().sin_cos());
            Vec3::new(s * across.0, -across.1 * up.1, across.1 * up.0)
        };
        let upper = toward(5. + 7. * (1. - size), 22. + 39. * size + 1.55 * beat);
        let elevation = 109. + 45.67 * size + 1.56 * palm_beat;
        let sweep = 3. - 9. * size + (5.8 + 4.6 * size) * beat;
        let fore = toward(elevation, sweep);
        let palm = toward(elevation + 10. + 4.5 * size, sweep + 6.2 * palm_beat - 2.6);
        let thumb = Vec3::new(-s, -0.136 + 0.043 * palm_beat, 0.013);
        // The T-pose limb runs along the side's X axis with the elbow crease
        // and the thumb toward +Z.
        let frame = |limb: Vec3, crease: Vec3| {
            let x = s * limb;
            let z = (crease - limb * crease.dot(limb)).normalize_or(Vec3::Z);
            Quat::from_mat3(&Mat3::from_cols(x, z.cross(x), z))
        };
        let shoulder = frame(upper, fore);
        let flex = upper.cross(fore).length().atan2(upper.dot(fore));
        let hand = (shoulder * elbow(s, flex)).inverse() * frame(palm, thumb);
        let hand = if hand.w < 0. { -hand } else { hand };
        let twist = 2. * hand.x.atan2(hand.w);
        Self {
            upper: Quat::from_rotation_y(yaw_deg.to_radians()) * shoulder,
            flex,
            twist,
            wrist: Quat::from_rotation_x(-twist) * hand,
        }
    }

    fn mix(self, to: Self, w: f32) -> Self {
        Self {
            upper: self.upper.slerp(to.upper, w),
            flex: self.flex + (to.flex - self.flex) * w,
            twist: self.twist + (to.twist - self.twist) * w,
            // The palm opens after the forearm has led.
            wrist: self.wrist.slerp(to.wrist, w * w),
        }
    }
}

fn sign(side: usize) -> f32 {
    if side == 0 { 1. } else { -1. }
}

fn within(x: f32, fallback: f32, low: f32, high: f32) -> f32 {
    if x.is_finite() { x } else { fallback }.clamp(low, high)
}

/// Quintic ease with zero speed and acceleration at both ends.
fn ease(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    x * x * x * (10. + x * (6. * x - 15.))
}

/// Rises over `ramp` and falls again, `lag` later than the leading joint.
fn gate(phase: f32, lag: f32, ramp: f32) -> f32 {
    ease((phase - lag) / ramp) - ease((phase - (1. - LAG - ramp) - lag) / ramp)
}

/// Pitch, yaw and roll in degrees, applied roll first.
fn orient(deg: Vec3) -> Quat {
    Quat::from_rotation_y(deg.y.to_radians())
        * Quat::from_rotation_x(deg.x.to_radians())
        * Quat::from_rotation_z(deg.z.to_radians())
}

fn elbow(sign: f32, flex: f32) -> Quat {
    Quat::from_rotation_y(-sign * flex)
}

/// A minimum rounded over `width`, never above the smallest value.
fn soft_min(values: [f32; 3], width: f32) -> f32 {
    let low = values[0].min(values[1]).min(values[2]);
    let sum: f32 = values.iter().map(|v| ((low - v) / width).exp()).sum();
    low - width * sum.ln()
}

/// Samples one gesture. Equal states give bit-equal poses.
pub(crate) fn sample_gesture(state: &GestureState) -> GesturePose {
    let state = state.sanitized();
    let body = match state.kind {
        GestureKind::TurnWave => turn_wave(&state),
        GestureKind::Bow => bow(&state),
        GestureKind::WeightShiftLook => weight_shift_look(&state),
        GestureKind::TwoHandOffer => two_hand_offer(&state),
    };
    let end_s = state.phase.min(1. - state.phase) * state.duration_s;
    solve(&body, &state.legs, ease(end_s / HANDOVER_S))
}

/// Hips offset, pelvis roll and chest roll for weight on one leg. `shift` is
/// -1 to 1, positive onto the left leg.
fn weight_on(shift: f32, legs: &Legs) -> (Vec3, f32, f32) {
    (
        Vec3::X * shift * SHIFT_LEGS * (legs.thigh_m + legs.shin_m),
        shift * SHIFT_PELVIS_DEG,
        shift * SHIFT_CHEST_DEG,
    )
}

fn turn_wave(state: &GestureState) -> Body {
    let u = state.phase;
    let yaw = |[share, lag]: [f32; 2]| state.yaw_deg * share * gate(u, lag, TURN_RAMP);
    let [pelvis, chest, head] = [TURN_PELVIS, TURN_CHEST, TURN_HEAD].map(yaw);
    // Lean away from the raised arm.
    let shift = -sign(state.side) * WAVE_SHIFT * state.amount * gate(u, 0., SHIFT_RAMP);
    let (root_m, pelvis_roll, chest_roll) = weight_on(shift, &state.legs);

    let ramp = (WAVE_RAISE_S / state.duration_s).min(WAVE_RAISE_MAX);
    let raise = gate(u, 0.06, ramp);
    let cycles = WAVE_CYCLES * (u / (1. - LAG) - 0.18) / 0.64;
    let swing = |lag: f32| (std::f32::consts::TAU * (cycles - lag)).sin() * raise;
    let size = 0.1 + 0.9 * state.amount;
    let mut arms = [0, 1].map(|side| HANG.arm(side, chest));
    let wave = Arm::wave(state.side, chest, size, swing(0.), swing(WAVE_PALM_LAG));
    arms[state.side] = arms[state.side].mix(wave, raise);
    let mut shrug = [0.; 2];
    shrug[state.side] = raise;
    Body {
        root_m,
        pelvis_deg: Vec3::new(0., pelvis, pelvis_roll),
        chest_deg: Vec3::new(0., chest, chest_roll),
        head_deg: Vec3::new(state.pitch_deg * gate(u, TURN_HEAD[1], TURN_RAMP), head, 0.),
        shrug,
        arms,
        crouch: 0.,
    }
}

fn bow(state: &GestureState) -> Body {
    let u = state.phase;
    let leg = state.legs.thigh_m + state.legs.shin_m;
    let [hinge, follow, dip] = [0., 0.04, 0.08].map(|lag| state.amount * gate(u, lag, BOW_RAMP));
    // The hands travel as far as the trunk bows, so a nod barely moves them.
    let arms = HANG.mix(BOW_ARMS, state.amount * gate(u, 0.02, BOW_RAMP));
    Body {
        root_m: Vec3::new(0., -BOW_DROP_LEGS, -BOW_BACK_LEGS) * hinge * leg,
        pelvis_deg: Vec3::X * BOW_DEG * BOW_HINGE * hinge,
        chest_deg: Vec3::X * BOW_DEG * follow,
        head_deg: Vec3::X * (BOW_DEG * follow + BOW_HEAD_DIP_DEG * dip),
        shrug: [0.; 2],
        arms: [0, 1].map(|side| arms.arm(side, 0.)),
        crouch: 0.,
    }
}

fn weight_shift_look(state: &GestureState) -> Body {
    let u = state.phase;
    let yaw = |[share, lag]: [f32; 2]| state.yaw_deg * share * gate(u, lag, LOOK_RAMP);
    let [pelvis, chest, head] = [LOOK_PELVIS, LOOK_CHEST, LOOK_HEAD].map(yaw);
    let pitch = state.pitch_deg * gate(u, 0., LOOK_RAMP);
    let chest_pitch = LOOK_CHEST_PITCH * state.pitch_deg * gate(u, LOOK_CHEST[1], LOOK_RAMP);
    let shift = sign(state.side) * state.amount * gate(u, 0., SHIFT_RAMP);
    let (root_m, pelvis_roll, chest_roll) = weight_on(shift, &state.legs);
    // The arms hang and settle after the trunk.
    let settle = state.amount * gate(u, 0.1, SHIFT_RAMP);
    let arms = [0, 1].map(|side| {
        let mut reach = HANG;
        reach.lift += 3. * settle;
        reach.flex += if side == state.side { 3. } else { 8. } * settle;
        reach.arm(side, chest)
    });
    Body {
        root_m,
        pelvis_deg: Vec3::new(0., pelvis, pelvis_roll),
        chest_deg: Vec3::new(chest_pitch, chest, chest_roll),
        head_deg: Vec3::new(pitch, head, 0.),
        shrug: [0.; 2],
        arms,
        crouch: 0.,
    }
}

/// Share of the offer lift at `u`, held until the release.
fn offer_raise(u: f32) -> f32 {
    ease((u - 0.36) / 0.3) - ease((u - 0.7) / 0.3)
}

/// Arm angles of the offer at `u`, before the palms are steadied.
fn offer_reach(u: f32) -> Reach {
    HANG.mix(LOW_REACH, ease((u - 0.03) / 0.31) - ease((u - 0.7) / 0.3))
        .mix(OFFER, offer_raise(u))
}

fn two_hand_offer(state: &GestureState) -> Body {
    let u = state.phase;
    let leg = state.legs.thigh_m + state.legs.shin_m;
    let crouch = state.amount * (ease(u / 0.32) - ease((u - 0.34) / 0.3));
    let trunk = state.amount * (ease((u - 0.02) / 0.32) - ease((u - 0.37) / 0.3));
    let raise = offer_raise(u);
    let lean = OFFER_LEAN_DEG * raise * state.amount;
    let arms = offer_reach(u);
    let [rise, fall] = [OFFER_STEADY_IN, OFFER_STEADY_OUT].map(|[at, len]| ease((u - at) / len));
    let steady = OFFER_STEADY * (rise - fall);
    Body {
        root_m: Vec3::new(
            0.,
            -CROUCH_LEGS * crouch,
            -CROUCH_LEGS * CROUCH_BACK * crouch - OFFER_BACK_LEGS * raise,
        ) * leg,
        pelvis_deg: Vec3::X * (CROUCH_PELVIS_DEG * trunk + 0.3 * lean),
        chest_deg: Vec3::X * (CROUCH_CHEST_DEG * trunk + lean),
        head_deg: Vec3::X * (CROUCH_HEAD_DEG * trunk + 4. * raise),
        shrug: [0.4 * raise; 2],
        arms: [0, 1].map(|side| {
            let arm = arms.arm(side, 0.);
            if steady > 0. {
                arm.steady(side, OFFER.arm(side, 0.), steady)
            } else {
                arm
            }
        }),
        crouch,
    }
}

/// Fixes the ankles, lowers the hips into reach, then turns model-space
/// orientations into parent-relative ones.
fn solve(body: &Body, legs: &Legs, weight: f32) -> GesturePose {
    let mut pose = GesturePose {
        root_m: body.root_m,
        drop_m: -body.root_m.y,
        turns: [Quat::IDENTITY; BONES],
        weight,
    };
    let [pelvis, chest, head] = [body.pelvis_deg, body.chest_deg, body.head_deg].map(orient);
    let spine = pelvis.lerp(chest, SPINE_MIX);
    let neck = chest.lerp(head, NECK_MIX);
    pose.set(Bone::Hips, pelvis);
    pose.set(Bone::Spine, pelvis.inverse() * spine);
    pose.set(Bone::Chest, spine.inverse() * chest);
    pose.set(Bone::Neck, chest.inverse() * neck);
    pose.set(Bone::Head, neck.inverse() * head);

    for (side, arm) in body.arms.iter().enumerate() {
        let s = sign(side);
        let shoulder = orient(Vec3::new(0., -s * 6., s * 3.) * body.shrug[side]);
        let half_twist = Quat::from_rotation_x(0.5 * arm.twist);
        pose.set(Bone::Shoulder(side), shoulder);
        pose.set(
            Bone::UpperArm(side),
            (chest * shoulder).inverse() * arm.upper,
        );
        pose.set(Bone::LowerArm(side), elbow(s, arm.flex) * half_twist);
        pose.set(Bone::Hand(side), half_twist * arm.wrist);
    }

    let leg = legs.thigh_m + legs.shin_m;
    let rest = [0, 1].map(|side| legs.hip_m * Vec3::new(sign(side), 1., 1.));
    // The hips cannot rise beyond what either planted leg reaches.
    let reach = leg * (1. - KNEE_MARGIN_LEGS);
    let ceiling = |side: usize| {
        let hip = pelvis * rest[side];
        let ankle = rest[side] - Vec3::Y * leg;
        let flat = (pose.root_m + hip - ankle).with_y(0.).length_squared();
        ankle.y + (reach * reach - flat).max(0.).sqrt() - hip.y
    };
    pose.root_m.y = soft_min([pose.root_m.y, ceiling(0), ceiling(1)], CEILING_LEGS * leg);
    for (side, rest) in rest.into_iter().enumerate() {
        let hip = pose.root_m + pelvis * rest;
        let down = rest - Vec3::Y * leg - hip;
        let span = down.length().max(1e-4);
        let down = down / span;
        let out = sign(side) * (KNEE_OUT + KNEE_OUT_CROUCH * body.crouch);
        let pole = Vec3::new(out, 0., 1.);
        let pole = (pole - down * pole.dot(down)).normalize_or(Vec3::Z);
        let along =
            (legs.thigh_m * legs.thigh_m - legs.shin_m * legs.shin_m + span * span) / (2. * span);
        let bend = (legs.thigh_m * legs.thigh_m - along * along).max(0.).sqrt();
        let knee = down * along + pole * bend;
        let point = |v: Vec3| Quat::from_rotation_arc(Vec3::NEG_Y, v.normalize_or(Vec3::NEG_Y));
        let thigh = point(knee);
        let shin = point(down * span - knee);
        pose.set(Bone::UpperLeg(side), pelvis.inverse() * thigh);
        pose.set(Bone::LowerLeg(side), thigh.inverse() * shin);
        pose.set(Bone::Foot(side), shin.inverse());
    }
    pose
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap;
    use std::{hint::black_box, time::Instant};

    #[test]
    fn offer_holds_the_whole_pose_between_lift_and_release() {
        let mut state = GestureState::new(GestureKind::TwoHandOffer, 0);
        state.duration_s = 2.6;
        state.legs.thigh_m = 0.5;
        state.legs.shin_m = 0.5;
        state.phase = 0.671875;
        let p = sample_gesture(&state);

        state.phase = 0.0;
        let pose = sample_gesture(&state);
        assert_eq!(pose.weight, 0.0);
        assert_eq!(pose.drop_m, 0.0);
        assert_eq!(pose.root_m.x, 0.0);
        assert_eq!(pose.root_m.z, 0.0);
        assert!(pose.root_m.z > -0.025);
        assert_ne!(pose, p);

        state.phase = 0.625;
        let pose = sample_gesture(&state);
        assert_eq!(pose.weight, 1.0);
        assert!(pose.drop_m > 0.0);
        assert_eq!(pose.root_m.x, 0.0);
        assert!(pose.root_m.z > -0.025);
        assert_ne!(pose, p);

        state.phase = 0.671875;
        let pose = sample_gesture(&state);
        assert_eq!(pose.weight, 1.0);
        assert_eq!(pose.drop_m, 0.0);
        assert_eq!(pose.root_m.x, 0.0);
        assert_eq!(pose.root_m.z, -0.025);
        assert_eq!(pose, p);

        state.phase = 0.6875;
        let pose = sample_gesture(&state);
        assert_eq!(pose.weight, 1.0);
        assert_eq!(pose.drop_m, 0.0);
        assert_eq!(pose.root_m.x, 0.0);
        assert_eq!(pose.root_m.z, -0.025);
        assert_eq!(pose, p);

        state.phase = 0.6953125;
        let pose = sample_gesture(&state);
        assert_eq!(pose.weight, 1.0);
        assert_eq!(pose.drop_m, 0.0);
        assert_eq!(pose.root_m.x, 0.0);
        assert_eq!(pose.root_m.z, -0.025);
        assert_eq!(pose, p);

        state.phase = 0.75;
        let pose = sample_gesture(&state);
        assert_eq!(pose.weight, 1.0);
        assert_eq!(pose.drop_m, 0.0);
        assert_eq!(pose.root_m.x, 0.0);
        assert!(pose.root_m.z > -0.025);
        assert_ne!(pose, p);

        state.phase = 1.0;
        let pose = sample_gesture(&state);
        assert_eq!(pose.weight, 0.0);
        assert_eq!(pose.drop_m, 0.0);
        assert_eq!(pose.root_m.x, 0.0);
        assert_eq!(pose.root_m.z, 0.0);
        assert!(pose.root_m.z > -0.025);
        assert_ne!(pose, p);
    }

    const HZ: f32 = 60.;
    /// Joint speed, and its change between two 60 Hz frames, in rad/s.
    const SPEED_LIMIT: f32 = 6.5;
    const JUMP_LIMIT: f32 = 1.3;

    fn at(state: GestureState, phase: f32) -> GesturePose {
        sample_gesture(&GestureState { phase, ..state })
    }

    /// Both sides at the default and the full range, looking to either side.
    fn takes(kind: GestureKind) -> Vec<GestureState> {
        let mut takes = Vec::new();
        for side in [0, 1] {
            let rest = GestureState::new(kind, side);
            takes.push(rest);
            for [yaw_deg, pitch_deg] in [[YAW_DEG, PITCH_DEG[1]], [-YAW_DEG, PITCH_DEG[0]]] {
                takes.push(GestureState {
                    amount: 1.,
                    yaw_deg,
                    pitch_deg,
                    ..rest
                });
            }
        }
        takes
    }

    /// Rotation from `a` to `b`. Exact for small angles, unlike `acos`.
    fn between(a: Quat, b: Quat) -> Vec3 {
        let turn = b * a.inverse();
        let turn = if turn.w < 0. { -turn } else { turn };
        turn.to_scaled_axis()
    }

    /// Joint positions from the solved pose, for contact and balance checks.
    struct Figure {
        ankles: [Vec3; 2],
        soles: [Quat; 2],
        hands: [Vec3; 2],
        palms: [Quat; 2],
        head: Quat,
        mass: Vec3,
    }

    fn figure(pose: &GesturePose, legs: &Legs) -> Figure {
        let hips = pose.turn(Bone::Hips);
        let spine = hips * pose.turn(Bone::Spine);
        let chest = spine * pose.turn(Bone::Chest);
        let neck = chest * pose.turn(Bone::Neck);
        let head = neck * pose.turn(Bone::Head);
        let waist = pose.root_m + hips * Vec3::Y * 0.08;
        let ribs = waist + spine * Vec3::Y * 0.12;
        let collar = ribs + chest * Vec3::Y * 0.2;
        let skull = collar + neck * Vec3::Y * 0.08;
        // Winter's segment masses as a share of the body.
        let mut mass = 0.497 * (pose.root_m * 0.45 + collar * 0.55);
        mass += 0.081 * (skull + head * Vec3::Y * 0.09);
        let mut out = Figure {
            ankles: [Vec3::ZERO; 2],
            soles: [Quat::IDENTITY; 2],
            hands: [Vec3::ZERO; 2],
            palms: [Quat::IDENTITY; 2],
            head,
            mass: Vec3::ZERO,
        };
        for side in [0, 1] {
            let limb = Vec3::X * sign(side);
            let shoulder = chest * pose.turn(Bone::Shoulder(side));
            let upper = shoulder * pose.turn(Bone::UpperArm(side));
            let fore = upper * pose.turn(Bone::LowerArm(side));
            let palm = fore * pose.turn(Bone::Hand(side));
            let root = collar + chest * (limb * 0.03 - Vec3::Y * 0.03) + shoulder * limb * 0.1;
            let bend = root + upper * limb * 0.24;
            let wrist = bend + fore * limb * 0.22;
            out.hands[side] = wrist + palm * limb * 0.08;
            out.palms[side] = palm;
            mass += 0.028 * root.midpoint(bend) + 0.016 * bend.midpoint(wrist);
            mass += 0.006 * out.hands[side];

            let thigh = hips * pose.turn(Bone::UpperLeg(side));
            let shin = thigh * pose.turn(Bone::LowerLeg(side));
            let hip = pose.root_m + hips * (legs.hip_m * Vec3::new(sign(side), 1., 1.));
            let knee = hip + thigh * Vec3::NEG_Y * legs.thigh_m;
            let ankle = knee + shin * Vec3::NEG_Y * legs.shin_m;
            out.ankles[side] = ankle;
            out.soles[side] = shin * pose.turn(Bone::Foot(side));
            mass += 0.1 * hip.midpoint(knee) + 0.0465 * knee.midpoint(ankle);
            mass += 0.0145 * (ankle + Vec3::Z * 0.05);
        }
        out.mass = mass;
        out
    }

    #[test]
    fn every_phase_is_a_unit_pose_between_two_neutral_stands() {
        for kind in GestureKind::ALL {
            for state in takes(kind) {
                let neutral = at(state, 0.);
                assert_eq!(neutral.weight, 0.);
                for step in 0..=1000 {
                    let pose = at(state, step as f32 / 1000.);
                    assert!(pose.root_m.is_finite(), "{kind:?} {step}");
                    assert!((0. ..=1.).contains(&pose.weight));
                    assert!(pose.turns.iter().all(|q| q.is_normalized()));
                }
                assert_eq!(at(state, 0.5).weight, 1.);
                let end = at(state, 1.);
                assert_eq!(end.weight, 0.);
                assert!(end.root_m.distance(neutral.root_m) < 1e-5);
                for (a, b) in neutral.turns.into_iter().zip(end.turns) {
                    assert!(between(a, b).length() < 1e-4, "{kind:?}");
                }
            }
        }
    }

    #[test]
    fn joints_never_snap() {
        for kind in GestureKind::ALL {
            let mut worst = [0_f32; 4];
            for state in takes(kind) {
                // The shortest take is the fastest one a caller can request.
                for duration_s in [state.duration_s, 0.] {
                    let state = GestureState {
                        duration_s,
                        ..state
                    };
                    let shortest = usize::from(duration_s == 0.);
                    // A snap keeps its size at a finer step, so its speed grows.
                    for (column, hz) in [HZ, 32. * HZ].into_iter().enumerate() {
                        let seconds = state.sanitized().duration_s;
                        let frames = (seconds * hz).round() as usize;
                        let pose = |frame: usize| at(state, frame as f32 / frames as f32);
                        let mut last = pose(0);
                        let mut speeds = [Vec3::ZERO; BONES];
                        for frame in 1..=frames {
                            let next = pose(frame);
                            for (i, speed) in speeds.iter_mut().enumerate() {
                                let now = between(last.turns[i], next.turns[i]) * hz;
                                assert!(
                                    now.length() < SPEED_LIMIT,
                                    "{kind:?} bone {i} at {hz} Hz, frame {frame}: {}",
                                    now.length()
                                );
                                worst[shortest] = worst[shortest].max(now.length());
                                if column == 0 {
                                    let jump = now.distance(*speed);
                                    worst[2 + shortest] = worst[2 + shortest].max(jump);
                                    assert!(
                                        jump < JUMP_LIMIT,
                                        "{kind:?} bone {i} frame {frame}: {jump}"
                                    );
                                }
                                *speed = now;
                            }
                            last = next;
                        }
                    }
                }
            }
            println!(
                "{kind:?}: peak {:.2} rad/s, jump {:.2}; shortest take {:.2}, {:.2}",
                worst[0], worst[2], worst[1], worst[3]
            );
        }
    }

    #[test]
    fn feet_stay_planted_under_a_balanced_body() {
        let long = Legs {
            thigh_m: 0.52,
            shin_m: 0.47,
            hip_m: Vec3::new(0.1, -0.06, 0.01),
        };
        for kind in GestureKind::ALL {
            let mut reach = [Vec3::INFINITY, Vec3::NEG_INFINITY];
            for (state, legs) in takes(kind)
                .into_iter()
                .flat_map(|s| [(s, s.legs), (s, long)])
            {
                let state = GestureState { legs, ..state };
                for step in 0..=200 {
                    let body = figure(&at(state, step as f32 / 200.), &legs);
                    for side in [0, 1] {
                        let rest = legs.hip_m * Vec3::new(sign(side), 1., 1.)
                            - Vec3::Y * (legs.thigh_m + legs.shin_m);
                        let slip = body.ankles[side].distance(rest);
                        assert!(slip < 1e-4, "{kind:?} step {step}: {slip} m");
                        assert!(between(body.soles[side], Quat::IDENTITY).length() < 1e-3);
                    }
                    if legs != long {
                        reach = [reach[0].min(body.mass), reach[1].max(body.mass)];
                    }
                }
            }
            println!(
                "{kind:?}: mass x {:.3}..{:.3} m, z {:.3}..{:.3} m",
                reach[0].x, reach[1].x, reach[0].z, reach[1].z
            );
            // Inside the outer edges of the soles, clear of heel and toe.
            assert!(reach[0].x > -0.1 && reach[1].x < 0.1, "{kind:?}");
            assert!(reach[0].z > -0.04 && reach[1].z < 0.12, "{kind:?}");
        }
    }

    #[test]
    fn left_and_right_takes_mirror_each_other() {
        let flip = |q: Quat| Quat::from_xyzw(q.x, -q.y, -q.z, q.w);
        for kind in GestureKind::ALL {
            for step in 0..=100 {
                let phase = step as f32 / 100.;
                let [left, right] = [0, 1].map(|side| at(GestureState::new(kind, side), phase));
                let mirrored = left.root_m * Vec3::new(-1., 1., 1.);
                assert!(mirrored.distance(right.root_m) < 1e-5);
                let near = |a: Bone, b: Bone| {
                    let gap = between(flip(left.turn(a)), right.turn(b)).length();
                    assert!(gap < 1e-3, "{kind:?} {a:?} at {phase}: {gap}");
                };
                for bone in [Bone::Hips, Bone::Spine, Bone::Chest, Bone::Neck, Bone::Head] {
                    near(bone, bone);
                }
                for sided in [
                    Bone::Shoulder,
                    Bone::UpperArm,
                    Bone::LowerArm,
                    Bone::Hand,
                    Bone::UpperLeg,
                    Bone::LowerLeg,
                    Bone::Foot,
                ] {
                    near(sided(0), sided(1));
                    near(sided(1), sided(0));
                }
            }
        }
    }

    #[test]
    fn the_pelvis_leads_the_turn_and_the_open_palm_faces_the_viewer() {
        let state = GestureState::new(GestureKind::TurnWave, 1);
        let yaw = |pose: &GesturePose| {
            let hips = pose.turn(Bone::Hips);
            let chest = hips * pose.turn(Bone::Spine) * pose.turn(Bone::Chest);
            [hips, chest, figure(pose, &state.legs).head].map(|q| {
                let sight = q * Vec3::Z;
                sight.x.atan2(sight.z).to_degrees()
            })
        };
        let hold = yaw(&at(state, 0.5));
        assert!((hold[2] - state.yaw_deg).abs() < 0.5, "{hold:?}");
        assert!(hold[0].abs() < hold[1].abs() && hold[1].abs() < hold[2].abs());
        let half = [0, 1, 2].map(|segment| {
            (0..1000)
                .position(|i| yaw(&at(state, i as f32 / 1000.))[segment] / hold[segment] > 0.5)
                .unwrap()
        });
        assert!(half[0] < half[1] && half[1] < half[2], "{half:?}");

        let pose = at(state, 0.5);
        let body = figure(&pose, &state.legs);
        // Weight on the left leg, away from the raised right hand.
        assert!(pose.root_m.x > 0.02);
        assert!(body.hands[1].y > body.hands[0].y + 0.4, "{:?}", body.hands);
        // The T-pose palm faces down. A greeting shows it to the front.
        let facing = Quat::from_rotation_y(-hold[1].to_radians()) * body.palms[1] * Vec3::NEG_Y;
        assert!(facing.z > 0.7, "{facing}");
        let fingers = body.palms[1] * Vec3::NEG_X;
        assert!(fingers.y > 0.7, "{fingers}");
    }

    #[test]
    fn the_bow_hinges_at_the_hips_and_the_offer_is_level() {
        let state = GestureState::new(GestureKind::Bow, 0);
        let pose = at(state, 0.45);
        let body = figure(&pose, &state.legs);
        let hinge = between(Quat::IDENTITY, pose.turn(Bone::Hips)).x;
        let head = between(Quat::IDENTITY, body.head).x;
        assert!(hinge > 0.25 && head > 1.8 * hinge, "{hinge} {head}");
        assert!(pose.root_m.z < -0.05);
        assert!(body.hands[0].x < 0.135, "{:?}", body.hands);

        let state = GestureState::new(GestureKind::TwoHandOffer, 0);
        let low = at(state, 0.33);
        let held = at(state, 0.68);
        assert!(low.root_m.y < -0.1 && held.root_m.y > -0.02);
        let [low, held] = [low, held].map(|pose| figure(&pose, &state.legs));
        assert!(held.hands[0].y > low.hands[0].y + 0.3);
        assert!((held.hands[0].y - held.hands[1].y).abs() < 1e-4);
        assert!(held.hands[0].z > 0.25, "{:?}", held.hands);
        for palm in held.palms {
            assert!((palm * Vec3::NEG_Y).y > 0.6, "palms up");
        }
    }

    /// `bow` holds the authored hips offset. `solve` records its height as
    /// `drop_m`, keeps x and z, and may only lower y to the legs' reach ceiling,
    /// so both ends are checked.
    #[test]
    fn bow_depth_scales_with_leg_length_on_either_side() {
        for side in [0, 1] {
            for (segment, amount, expected_y, expected_z) in [
                (0.4, 0.5, -0.0056, -0.052),
                (0.4, 1.0, -0.0112, -0.104),
                (0.5, 0.5, -0.007, -0.065),
                (0.5, 1.0, -0.014, -0.130),
            ] {
                let mut state = GestureState::new(GestureKind::Bow, side);
                state.legs.thigh_m = segment;
                state.legs.shin_m = segment;
                state.amount = amount;
                state.phase = 0.45;
                let case = format!("side {side}, segment {segment}, amount {amount}");

                let authored = bow(&state).root_m;
                let expected = Vec3::new(0.0, expected_y, expected_z);
                assert!(authored.distance(expected) <= 1e-6, "{case}: {authored}");

                let pose = at(state, 0.45);
                assert!(pose.root_m.x.abs() <= 1e-6, "{case}: {}", pose.root_m);
                assert!(
                    (pose.root_m.z - expected_z).abs() <= 1e-6,
                    "{case}: {}",
                    pose.root_m
                );
                assert!(
                    (pose.drop_m - (-expected_y)).abs() <= 1e-6,
                    "{case}: {}",
                    pose.drop_m
                );
                assert!(pose.root_m.y <= expected_y, "{case}: {}", pose.root_m);
            }
        }
    }

    #[test]
    fn a_shallow_bow_moves_the_arms_less_than_a_deep_one() {
        for side in [0, 1] {
            // Hand travel and arm joint turns from the stand to mid-bow.
            let travel = |amount: f32| {
                let state = GestureState {
                    amount,
                    ..GestureState::new(GestureKind::Bow, side)
                };
                let rest = at(state, 0.);
                let pose = at(state, 0.45);
                assert!(pose.root_m.is_finite());
                assert!(pose.turns.iter().all(|q| q.is_normalized()));
                [0, 1].map(|arm| {
                    [Bone::UpperArm(arm), Bone::LowerArm(arm), Bone::Hand(arm)].map(|bone| {
                        let turn = between(rest.turn(bone), pose.turn(bone)).length();
                        assert!(turn < std::f32::consts::FRAC_PI_2, "{bone:?} {turn}");
                        turn
                    })
                })
            };
            let [still, shallow, deep] = [0., 0.25, 1.].map(travel);
            for arm in [0, 1] {
                // The upper arm is relative to a chest that also bows, so
                // compare the elbow, whose travel is the arm's own.
                assert!(still[arm][1] < 1e-4, "{still:?}");
                assert!(shallow[arm][1] > 0., "{shallow:?}");
                assert!(deep[arm][1] > 3. * shallow[arm][1], "{shallow:?} {deep:?}");
            }
        }
    }

    /// The offer as it was, without the palm correction.
    fn unsteadied(state: GestureState, phase: f32) -> GesturePose {
        let state = GestureState { phase, ..state }.sanitized();
        let body = Body {
            arms: [0, 1].map(|side| offer_reach(state.phase).arm(side, 0.)),
            ..two_hand_offer(&state)
        };
        let end_s = state.phase.min(1. - state.phase) * state.duration_s;
        solve(&body, &state.legs, ease(end_s / HANDOVER_S))
    }

    /// The default rig, a long one and a short one.
    fn offer_fixtures() -> [GestureState; 3] {
        let rest = GestureState::new(GestureKind::TwoHandOffer, 0);
        let legs = |thigh_m, shin_m, hip_m| GestureState {
            legs: Legs {
                thigh_m,
                shin_m,
                hip_m,
            },
            ..rest
        };
        [
            rest,
            legs(0.52, 0.47, Vec3::new(0.1, -0.06, 0.01)),
            legs(0.34, 0.33, Vec3::new(0.07, -0.04, 0.)),
        ]
    }

    #[test]
    fn the_offer_palms_settle_toward_their_hold_during_the_lift() {
        let mut worst = [0_f32; 2];
        let mut samples = 0;
        for state in offer_fixtures() {
            for (column, sample) in [unsteadied, at].into_iter().enumerate() {
                let palms = |phase| figure(&sample(state, phase), &state.legs).palms;
                let held = palms(0.68).map(|q| q * Vec3::NEG_Y);
                for step in 56..=68 {
                    let now = palms(step as f32 / 100.).map(|q| q * Vec3::NEG_Y);
                    for side in [0, 1] {
                        let off = now[side].angle_between(held[side]).to_degrees();
                        worst[column] = worst[column].max(off);
                        samples += 1;
                    }
                }
            }
        }
        let [before, after] = worst;
        println!("offer palm: worst {before:.3} deg before, {after:.3} deg after");
        assert_eq!(samples, 2 * 13 * 2 * 3);
        assert!(before > 8., "{before}");
        assert!(after <= 0.7 * before, "{before} -> {after}");
    }

    #[test]
    fn the_palm_correction_is_small_and_leaves_the_rest_of_the_offer_alone() {
        for state in offer_fixtures() {
            let mut most = 0_f32;
            for step in 0..=1000 {
                let phase = step as f32 / 1000.;
                let [old, new] = [unsteadied(state, phase), at(state, phase)];
                // Rise, hold and release outside the window are bit-equal.
                if phase <= OFFER_STEADY_IN[0] || phase >= 0.66 {
                    assert_eq!(old, new, "{phase}");
                }
                assert_eq!(old.root_m, new.root_m);
                for (i, (a, b)) in old.turns.into_iter().zip(new.turns).enumerate() {
                    if [0, 1].map(|side| Bone::Hand(side).index()).contains(&i) {
                        most = most.max(between(a, b).length().to_degrees());
                    } else {
                        assert_eq!(a, b, "bone {i} at {phase}");
                    }
                }
                // Hand centres stay on their own sides and a hand's width apart.
                let [old, new] = [old, new].map(|pose| figure(&pose, &state.legs).hands);
                let [gap_old, gap_new] = [old, new].map(|[l, r]| l.distance(r));
                assert!(new[0].x > 0.05 && new[1].x < -0.05, "{phase}: {new:?}");
                assert!(gap_new > gap_old - 0.01, "{phase}: {gap_old} -> {gap_new}");
            }
            println!("offer palm: largest wrist correction {most:.3} deg");
            assert!(most > 1. && most < 8., "{most}");
        }
    }

    #[test]
    fn the_palm_correction_adds_no_faster_wrist_step() {
        let hands = [0, 1].map(|side| Bone::Hand(side).index());
        for state in offer_fixtures() {
            for duration_s in [state.duration_s, DURATION_S[0]] {
                let state = GestureState {
                    duration_s,
                    ..state
                };
                let frames = (duration_s * HZ).round() as usize;
                // Peak step per frame: each hand bone, then each palm in model space.
                let peaks = |sample: fn(GestureState, f32) -> GesturePose| {
                    let turns = |frame: usize| {
                        let pose = sample(state, frame as f32 / frames as f32);
                        let palms = figure(&pose, &state.legs).palms;
                        [
                            pose.turns[hands[0]],
                            pose.turns[hands[1]],
                            palms[0],
                            palms[1],
                        ]
                    };
                    let mut peaks = [0_f32; 4];
                    for frame in 1..=frames {
                        let [a, b] = [turns(frame - 1), turns(frame)];
                        for (i, peak) in peaks.iter_mut().enumerate() {
                            *peak = peak.max(between(a[i], b[i]).length().to_degrees());
                        }
                    }
                    peaks
                };
                let [old, new] = [peaks(unsteadied), peaks(at)];
                println!("offer palm: {duration_s} s peak step deg {old:?} -> {new:?}");
                for (old, new) in old.into_iter().zip(new) {
                    assert!(new <= old + 1e-3, "{old} -> {new}");
                }
            }
        }
    }

    #[test]
    fn weight_moves_onto_the_planted_leg_while_the_head_leads() {
        for side in [0, 1] {
            let state = GestureState::new(GestureKind::WeightShiftLook, side);
            let pose = at(state, 0.45);
            let mass = figure(&pose, &state.legs).mass;
            assert!(sign(side) * mass.x > 0.03, "{mass}");
            // The relaxed knee bends more than the planted one.
            let bend = |side| between(Quat::IDENTITY, pose.turn(Bone::LowerLeg(side))).length();
            assert!(bend(1 - side) > bend(side) + 0.05);
            let early = figure(&at(state, 0.15), &state.legs).head * Vec3::Z;
            assert!(sign(side) * early.x > 0.05);
        }
    }

    #[test]
    fn malformed_input_is_clamped_or_replaced() {
        let bad = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::MAX,
            f32::MIN,
            -1e-30,
        ];
        let edits: [fn(&mut GestureState, f32); 7] = [
            |s, x| s.phase = x,
            |s, x| s.duration_s = x,
            |s, x| s.amount = x,
            |s, x| s.yaw_deg = x,
            |s, x| s.pitch_deg = x,
            |s, x| (s.legs.thigh_m, s.legs.shin_m, s.side) = (x, x, usize::MAX),
            |s, x| s.legs.hip_m = Vec3::splat(x),
        ];
        for kind in GestureKind::ALL {
            let good = GestureState::new(kind, 0);
            assert_eq!(at(good, -3.), at(good, 0.));
            assert_eq!(at(good, 7.), at(good, 1.));
            for value in bad {
                for edit in edits {
                    let mut state = GestureState { phase: 0.4, ..good };
                    edit(&mut state, value);
                    let pose = sample_gesture(&state);
                    assert!(pose.root_m.is_finite() && pose.root_m.length() < 1.);
                    assert!((0. ..=1.).contains(&pose.weight));
                    assert!(pose.turns.iter().all(|q| q.is_normalized()), "{state:?}");
                    state.advance(value);
                    assert!((0. ..=1.).contains(&state.phase));
                }
            }
        }
        let mut state = GestureState::new(GestureKind::Bow, 0);
        let mut frames = 0;
        while state.advance(1. / HZ) {
            frames += 1;
        }
        assert!((190..=193).contains(&frames), "{frames}");
        assert_eq!(state.phase, 1.);
    }

    #[test]
    fn sampling_never_allocates() {
        let before = heap::count();
        drop(black_box(vec![0_u8; 64]));
        assert_eq!(
            heap::count() - before,
            1,
            "the counter must see allocations"
        );
        let before = heap::count();
        for kind in GestureKind::ALL {
            let mut state = GestureState::new(kind, 1);
            while state.advance(1. / HZ) {
                black_box(sample_gesture(black_box(&state)));
            }
        }
        assert_eq!(heap::count() - before, 0);
    }

    #[test]
    fn sampling_leaves_the_session_digest_alone() {
        use elnath_core::RegionId;
        use elnath_sim::{RegionIntent, SessionJournal};
        let bundle = elnath_worldgen::generate(RegionId {
            seed: 42,
            x: 0,
            z: 0,
        })
        .unwrap();
        let run = |gestures: bool| {
            let mut journal = SessionJournal::new_region(&bundle, 1).unwrap();
            let mut state = GestureState::new(GestureKind::TurnWave, 1);
            for tick in 0..180_usize {
                if gestures {
                    if !state.advance(1. / HZ) {
                        state = GestureState::new(GestureKind::ALL[tick % 4], 0);
                    }
                    black_box(sample_gesture(&state));
                }
                let step = if tick % 60 < 40 { [1, 0, 0] } else { [0; 3] };
                journal.step(&[RegionIntent::Move(step)]).unwrap();
            }
            journal.digest().unwrap()
        };
        assert_eq!(run(false), run(true));
    }

    /// `cargo test --release -p elnath_client ajian_gestures -- --ignored --nocapture`
    #[test]
    #[ignore = "release timing profile"]
    fn profile_sampling() {
        const SAMPLES: usize = 200_000;
        const ROUNDS: usize = 9;
        for kind in GestureKind::ALL {
            let state = GestureState::new(kind, 1);
            let before = heap::count();
            let mut rounds = [0_f64; ROUNDS];
            for round in &mut rounds {
                let start = Instant::now();
                for i in 0..SAMPLES {
                    let phase = i as f32 / SAMPLES as f32;
                    black_box(at(black_box(state), phase));
                }
                *round = start.elapsed().as_secs_f64() * 1e6 / SAMPLES as f64;
            }
            let heap = heap::count() - before;
            rounds.sort_by(f64::total_cmp);
            println!(
                "{kind:?}: median {:.3} us/pose, range {:.3}..{:.3}, {heap} allocations",
                rounds[ROUNDS / 2],
                rounds[0],
                rounds[ROUNDS - 1]
            );
            assert_eq!(heap, 0);
        }
    }
}
