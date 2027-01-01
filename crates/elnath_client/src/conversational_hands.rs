//! Optional hand gestures for a spoken line, ported from Ajian Motion
//! `movement/conversational_hands.py` and `gesture_pose.py` (MIT, see NOTICE).
//! Pure functions of the line and the time into it: no clock, journal or
//! simulation state and no heap use.
//!
//! Targets are built in upstream's frame (+X to the speaker's right) and
//! mirrored once into VRM 1.0 model space (+X left). Side 0 is the left.
//!
//! The envelope is evaluated at the time of each frame and never filtered, so a
//! short accent keeps its dip and recovery.

use super::elbow;
use ajian_motion::conversational_hands as upstream;
use bevy::math::{Mat3, Quat, Vec3};

/// Upstream's shortest gesture, recovery included, in seconds.
const MIN_S: f32 = 0.86;
/// Later phrases of a longer line extend the last stroke.
const STROKES: usize = 4;
/// Lags of the forearm, wrist and fingers behind the upper arm, in seconds.
const LAGS: [f32; 4] = [0., 0.033, 0.055, 0.075];
/// The last stroke of a line is down this long before the line ends. Holler et
/// al. (2017) saw faster replies to questions whose gesture retracted early.
const TURN_LEAD_S: f32 = 0.12;
/// Shortest span, hold included, of a last stroke that may come down early.
const TURN_SPAN_S: f32 = 0.8;
/// Anatomical bounds. Upstream leaves them to the host.
const MAX_FLEX_RAD: f32 = 2.5;
const MAX_TWIST_RAD: f32 = 1.9;
const MAX_WRIST_RAD: f32 = 0.52;

/// Upstream's hand shapes. A spoken line chooses `Palm`, `Path` or `Beat`. The
/// others need a referent that dialogue does not carry yet.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Form {
    /// A soft point with the index finger.
    Point,
    /// Both hands show a width.
    Extent,
    /// An open palm presents an idea.
    Palm,
    /// Fingers close round an imagined handle.
    Handle,
    /// The forearm traces a direction, for a hesitation or a thought.
    Path,
    /// One hand traces past the other.
    Landmark,
    /// A single downward accent.
    Beat,
}

impl Form {
    pub(crate) fn two_handed(self) -> bool {
        matches!(self, Self::Extent | Self::Landmark)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stroke {
    pub(crate) form: Form,
    /// Seconds from the start of the line.
    pub(crate) at: f32,
    /// Sets the speed of the rise, the accent and the recovery.
    pub(crate) duration: f32,
    /// Where the recovery ends. Later than `at + duration` for a hold.
    pub(crate) until: f32,
    /// 0 to 1, how wide the gesture is.
    pub(crate) range: f32,
    /// 0 to 1, how much the lead fingers tighten on the accent.
    pub(crate) emphasis: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Phrase {
    strokes: [Stroke; STROKES],
    len: usize,
}

impl Phrase {
    pub(crate) fn strokes(&self) -> &[Stroke] {
        &self.strokes[..self.len]
    }

    pub(crate) fn end_s(&self) -> f32 {
        self.strokes().last().map_or(0., |s| s.until)
    }
}

/// A listener answers with one small beat, never the speaker's whole phrase.
/// The gesture track reserves the waving arm or both arms during an offer.
pub(crate) fn acknowledgement(line: &str) -> Phrase {
    let mut phrase = plan(line);
    if phrase.len > 0 {
        phrase.len = 1;
        phrase.strokes[0] = Stroke {
            form: Form::Beat,
            at: 0.,
            duration: MIN_S,
            until: MIN_S,
            range: 0.2,
            emphasis: 0.25,
        };
    }
    phrase
}

fn pauses(c: char) -> bool {
    matches!(
        c,
        '.' | ',' | ';' | ':' | '!' | '?' | '…' | '。' | '、' | '！' | '？' | '，'
    )
}

/// One stroke per phrase of the line, timed by the mouth's own syllables. A
/// phrase too short for a gesture joins its neighbour, as an upstream `hold`
/// does. A line shorter than one gesture leaves the hands still.
pub(crate) fn plan(line: &str) -> Phrase {
    let rest = Stroke {
        form: Form::Palm,
        at: 0.,
        duration: 0.,
        until: 0.,
        range: 0.,
        emphasis: 0.,
    };
    let mut phrase = Phrase {
        strokes: [rest; STROKES],
        len: 0,
    };
    let (mut start, mut now, mut read) = (0., 0., 0);
    for text in line.split_inclusive(pauses) {
        read += text.len();
        now += crate::viseme::duration(text);
        // A run of marks such as an ellipsis belongs to the phrase before it.
        let words = text.chars().any(|c| !pauses(c) && !c.is_whitespace());
        if now - start < MIN_S || !words || phrase.len == STROKES {
            if let Some(last) = phrase.len.checked_sub(1) {
                phrase.strokes[last].until = now;
                start = now;
            }
            continue;
        }
        let (form, range, emphasis) = match text.trim_end().chars().next_back() {
            Some('!' | '！') => (Form::Beat, 0.7, 1.),
            Some('?' | '？') => (Form::Palm, 0.5, 0.),
            Some('…') => (Form::Path, 0.4, 0.),
            // Each ASCII dot ends its own piece, so the other two lie ahead.
            Some('.') if line[read..].starts_with("..") => (Form::Path, 0.4, 0.),
            // Statements take turns, so a long line does not repeat one shape.
            _ if phrase.len % 2 == 1 => (Form::Beat, 0.4, 0.4),
            _ => (Form::Palm, 0.35, 0.),
        };
        phrase.strokes[phrase.len] = Stroke {
            form,
            at: start,
            duration: now - start,
            until: now,
            range,
            emphasis,
        };
        phrase.len += 1;
        start = now;
    }
    phrase
}

/// Directions in model space and finger demands of one hand at full weight.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Target {
    upper: Vec3,
    lower: Vec3,
    palm: Vec3,
    curl: [f32; 4],
    spread: f32,
}

/// `locus` is -1, 0 or 1 for left, unknown or right of the speaker.
fn sampler_target(
    form: Form,
    side: usize,
    lead: usize,
    range: f32,
    locus: f32,
) -> upstream::Target {
    let out = if side == 1 { 1. } else { -1. };
    let mut offset = out * locus;
    let anchor = form == Form::Landmark && side != lead;
    let mut scale = 0.58 + 0.28 * range;
    if form == Form::Point {
        scale += 0.08;
    } else if form == Form::Beat || anchor {
        scale -= 0.13;
    } else if form == Form::Handle {
        scale -= 0.06;
    }
    let mut forward = 0.025 + 0.63 * scale * scale;
    let up = -1. + 0.38 * scale * scale;
    let (outward, azimuth, pitch, roll, curl, spread);
    match form {
        Form::Point | Form::Path | Form::Landmark if !anchor => {
            let ray = form == Form::Point;
            let cross = (-offset).max(0.);
            outward = 0.24 + if ray { 0.16 } else { 0.27 } * offset - 0.08 * cross;
            forward += 0.18 + 0.15 * cross;
            azimuth = (0.56 * offset - 0.22).atan2(if ray { 0.73 } else { 0.55 });
            pitch = 0.02 + 0.16 * range + if form == Form::Landmark { 0.17 } else { 0. };
            roll = if ray { -0.80 } else { -0.31 };
            (curl, spread) = if ray {
                ([0.02, 0.76, 0.83, 0.86], 0.025)
            } else {
                ([0.21; 4], 0.09)
            };
        }
        Form::Handle => {
            outward = 0.30 + 0.17 * offset;
            forward += 0.13;
            azimuth = -0.40 + 0.43 * offset;
            pitch = -0.16 + 0.16 * range;
            roll = -0.83;
            (curl, spread) = ([0.80, 0.87, 0.89, 0.85], 0.015);
        }
        Form::Extent | Form::Landmark => {
            let width = if anchor { 0.20 } else { range };
            if anchor {
                offset = 0.;
            }
            outward = 0.25 + 0.22 * width + 0.09 * offset;
            azimuth = -0.41 + 0.61 * width + 0.22 * offset;
            pitch = -0.08 + 0.21 * width;
            roll = 0.;
            (curl, spread) = ([0.10; 4], 0.26 + 0.36 * width);
        }
        Form::Palm => {
            outward = 0.34 + 0.14 * offset;
            azimuth = -0.28 + 0.43 * offset;
            pitch = 0.04 + 0.17 * range;
            roll = 0.83 + 0.26 * range;
            (curl, spread) = ([0.07; 4], 0.36 + 0.34 * range);
        }
        Form::Beat | Form::Point | Form::Path => {
            outward = 0.405 + 0.28 * scale * scale * range;
            azimuth = -0.30 + 0.09 * range;
            pitch = -0.34 + 0.30 * range;
            roll = 0.;
            (curl, spread) = ([0.32; 4], 0.12 + 0.12 * range);
        }
    }
    let (a, b) = azimuth.sin_cos();
    let (p, q) = pitch.sin_cos();
    let (y, x) = roll.sin_cos();
    // Use plain arrays across the two glam versions.
    upstream::Target {
        upper: Vec3::new(out * outward, up, forward)
            .normalize()
            .to_array()
            .map(f64::from)
            .into(),
        lower: [out * a * q, p, b * q].map(f64::from).into(),
        palm: [-out * (x * b + y * a * p), y * q, x * a - y * b * p]
            .map(f64::from)
            .into(),
        curl: curl.map(f64::from),
        spread: spread.into(),
        emphasis: 0.,
    }
}

impl From<upstream::Target> for Target {
    fn from(held: upstream::Target) -> Self {
        // Reflect X once, after the sampler applies its accent.
        let model = |[x, y, z]: [f64; 3]| Vec3::new(-x as f32, y as f32, z as f32);
        Self {
            upper: model(held.upper.to_array()),
            lower: model(held.lower.to_array()),
            palm: model(held.palm.to_array()),
            curl: held.curl.map(|x| x as f32),
            spread: held.spread as f32,
        }
    }
}

/// One hand of one frame. Rotations are deltas from the T-pose relative to the
/// parent bone, as `locomotion::Joint::rotated` takes them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Hand {
    pub(crate) upper: Quat,
    pub(crate) lower: Quat,
    pub(crate) wrist: Quat,
    /// Degrees in the digit order and layout of `hand_pose`.
    pub(crate) digits: [[f32; 4]; 5],
    /// Blend of the upper arm, forearm, wrist and fingers, 0 at rest.
    pub(crate) weights: [f32; 4],
}

impl Hand {
    /// Scales every blend, to give the hand up to something more urgent.
    pub(crate) fn faded(mut self, gain: f32) -> Self {
        self.weights = self.weights.map(|w| w * gain.clamp(0., 1.));
        self
    }
}

/// Orientation of a T-pose limb of `side` that runs along `limb` with `toward`
/// on its +Z side.
fn frame(sign: f32, limb: Vec3, toward: Vec3) -> Quat {
    let x = sign * limb;
    let z = (toward - limb * toward.dot(limb)).normalize_or(Vec3::Z);
    Quat::from_mat3(&Mat3::from_cols(x, z.cross(x), z))
}

fn capped(turn: Quat, limit: f32) -> Quat {
    let angle = turn.angle_between(Quat::IDENTITY);
    if angle > limit {
        Quat::IDENTITY.slerp(turn, limit / angle)
    } else {
        turn
    }
}

fn pose(target: Target, side: usize, weights: [f32; 4], stress: f32) -> Hand {
    let sign = if side == 0 { 1. } else { -1. };
    let upper = frame(sign, target.upper, target.lower);
    let flex = target.upper.angle_between(target.lower).min(MAX_FLEX_RAD);
    // The T-pose hand runs along the limb with the palm down.
    let x = sign * target.lower;
    let y = -target.palm;
    let held = Quat::from_mat3(&Mat3::from_cols(x, y, x.cross(y)));
    let hand = (upper * elbow(sign, flex)).inverse() * held;
    let hand = if hand.w < 0. { -hand } else { hand };
    // The forearm and the wrist share the roll. The wrist keeps a bounded bend.
    let twist = (2. * hand.x.atan2(hand.w)).clamp(-MAX_TWIST_RAD, MAX_TWIST_RAD);
    let wrist = capped(Quat::from_rotation_x(-twist) * hand, MAX_WRIST_RAD);
    let half = Quat::from_rotation_x(0.5 * twist);
    let grip = target.curl.iter().sum::<f32>() / 4.;
    let digits = std::array::from_fn(|digit| {
        if digit == 4 {
            [
                12. - 4. * grip,
                6. + 18. * grip,
                5. + 14. * grip,
                12. * grip,
            ]
        } else {
            let bend = target.curl[digit] * (1. + 0.12 * stress);
            let fan = (1.5 - digit as f32) * 5. * target.spread;
            [36. * bend, 76. * bend, 42. * bend, fan]
        }
    });
    Hand {
        upper: upper.normalize(),
        lower: (elbow(sign, flex) * half).normalize(),
        wrist: (half * wrist).normalize(),
        digits,
        weights,
    }
}

/// The hands of `stroke` at `time` seconds into the line, led by `lead`.
pub(crate) fn sample(stroke: &Stroke, lead: usize, time: f32) -> [Option<Hand>; 2] {
    recovering(stroke, lead, time, 0.)
}

/// `sample` for the last planned stroke of a line. Its recovery ends
/// `TURN_LEAD_S` early if the stroke is long enough for every joint to finish
/// its rise first. It only moves the hands: nothing reads it as a turn.
pub(crate) fn sample_final(stroke: &Stroke, lead: usize, time: f32) -> [Option<Hand>; 2] {
    recovering(stroke, lead, time, TURN_LEAD_S)
}

/// Seconds of the rise and of the recovery, lags aside.
fn ramps(duration: f32) -> (f32, f32) {
    ((duration * 0.39).min(0.46), (duration * 0.42).min(0.52))
}

/// `early` if the stroke can give it up without the recovery of any joint
/// meeting its rise, else 0.
fn lead_out(stroke: &Stroke, early: f32) -> f32 {
    let span = stroke.until - stroke.at;
    let (rise, fall) = ramps(stroke.duration);
    // The fingers trail most, so their rise ends last and their fall starts first.
    let lag = LAGS[LAGS.len() - 1];
    if span >= TURN_SPAN_S && span - early - (fall + lag) > lag + rise {
        early
    } else {
        0.
    }
}

fn recovering(stroke: &Stroke, lead: usize, time: f32, early: f32) -> [Option<Hand>; 2] {
    let lead = lead.min(1);
    let unit = |v: f32| if v.is_finite() { v.clamp(0., 1.) } else { 0. };
    let (range, emphasis) = (unit(stroke.range), unit(stroke.emphasis));
    // A NaN time fails both bounds and leaves the hands at rest.
    if !(time > stroke.at && time < stroke.until && stroke.duration > 0.) {
        return [None; 2];
    }
    // Keep the allocation-free viseme planner and hand arbitration. The
    // upstream batch planner owns strings and vectors. A stack Decision
    // samples the same envelope, accent, wrist and digit lags without them.
    use upstream::Form as F;
    let form = match stroke.form {
        Form::Palm => F::Palm,
        Form::Beat => F::Beat,
        Form::Path => F::Path,
        Form::Point => F::Point,
        Form::Extent => F::Extent,
        Form::Handle => F::Handle,
        Form::Landmark => F::Landmark,
    };
    let decision = upstream::Decision {
        index: 0,
        at: stroke.at.into(),
        duration: stroke.duration.into(),
        until: (stroke.until - lead_out(stroke, early)).into(),
        form: Some(form),
        locus: upstream::Locus::Unknown,
        choice: upstream::Choice::Launch,
        reason: "dialogue",
        lead: Some(upstream::SIDES[lead]),
        extends: None,
        referent: None,
        feature: None,
        hands: [0, 1].map(|side| {
            (side == lead || stroke.form.two_handed()).then(|| upstream::Target {
                emphasis: if side == lead { emphasis.into() } else { 0. },
                ..sampler_target(stroke.form, side, lead, range, 0.)
            })
        }),
    };
    [0, 1].map(|side| {
        let sample = decision.sample(upstream::SIDES[side], time.into())?;
        let weights = [sample.upper, sample.lower, sample.wrist, sample.digits].map(|w| w as f32);
        Some(pose(
            sample.target.into(),
            side,
            weights,
            sample.stress as f32,
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(form: Form, side: usize, lead: usize, range: f32, locus: f32) -> Target {
        sampler_target(form, side, lead, range, locus).into()
    }

    const FORMS: [Form; 7] = [
        Form::Point,
        Form::Extent,
        Form::Palm,
        Form::Handle,
        Form::Path,
        Form::Landmark,
        Form::Beat,
    ];
    const HZ: f32 = 60.;

    fn stroke(form: Form, range: f32) -> Stroke {
        Stroke {
            form,
            at: 0.,
            duration: 1.5,
            until: 1.5,
            range,
            emphasis: 1.,
        }
    }

    fn mirrored(v: Vec3) -> Vec3 {
        Vec3::new(-v.x, v.y, v.z)
    }

    #[test]
    fn every_shape_is_a_unit_frame_mirrored_between_the_hands() {
        for form in FORMS {
            for range in [0., 0.5, 1.] {
                for locus in [-1., 0., 1.] {
                    for lead in [0, 1] {
                        for side in [0, 1] {
                            let a = target(form, side, lead, range, locus);
                            for v in [a.upper, a.lower, a.palm] {
                                assert!((v.length() - 1.).abs() < 1e-5, "{form:?} {v}");
                            }
                            assert!(a.lower.dot(a.palm).abs() < 1e-5, "{form:?}");
                            let b = target(form, 1 - side, 1 - lead, range, -locus);
                            assert!(a.upper.abs_diff_eq(mirrored(b.upper), 1e-5));
                            assert!(a.lower.abs_diff_eq(mirrored(b.lower), 1e-5));
                            assert!(a.palm.abs_diff_eq(mirrored(b.palm), 1e-5));
                            assert_eq!((a.curl, a.spread), (b.curl, b.spread));
                        }
                    }
                }
                // VRM +X is the left, so each upper arm hangs outward and down.
                for side in [0, 1] {
                    let held = target(form, side, side, range, 0.);
                    let outward = if side == 0 { 1. } else { -1. };
                    assert!(outward * held.upper.x > 0., "{form:?} {side}");
                    assert!(held.upper.y < -0.5 && held.lower.z > 0.);
                }
            }
        }
    }

    #[test]
    fn solved_arms_point_where_the_target_does_within_joint_limits() {
        for form in FORMS {
            for side in [0, 1] {
                let sign = if side == 0 { 1. } else { -1. };
                let held = target(form, side, side, 0.5, 0.);
                let hand = pose(held, side, [1.; 4], 1.);
                let along = Vec3::X * sign;
                assert!(
                    (hand.upper * along).abs_diff_eq(held.upper, 1e-4),
                    "{form:?}"
                );
                let fore = hand.upper * hand.lower * along;
                assert!(fore.abs_diff_eq(held.lower, 1e-4), "{form:?} {fore}");
                // The elbow only hinges forward and the forearm only rolls.
                let half = hand.lower.angle_between(Quat::IDENTITY);
                assert!(half < MAX_FLEX_RAD + 1e-3);
                let roll = elbow(sign, held.upper.angle_between(held.lower)).inverse() * hand.lower;
                assert!(roll.y.abs() < 1e-3 && roll.z.abs() < 1e-3, "{form:?}");
                let twist = Quat::from_rotation_x(0.5 * 2. * roll.x.atan2(roll.w));
                let wrist = twist.inverse() * hand.wrist;
                assert!(wrist.angle_between(Quat::IDENTITY) <= MAX_WRIST_RAD + 1e-3);
                let palm = hand.upper * hand.lower * hand.wrist * Vec3::NEG_Y;
                // The wrist's bend limit costs `Palm` the most, 0.36 rad.
                assert!(palm.angle_between(held.palm) < 0.4, "{form:?} {palm}");
                // An open palm faces up; a handle and a point turn it down.
                match form {
                    Form::Palm => assert!(palm.y > 0.5, "{side} {palm}"),
                    Form::Handle | Form::Point => assert!(palm.y < -0.4, "{form:?} {palm}"),
                    _ => {}
                }
                for (digit, row) in hand.digits.iter().enumerate().take(4) {
                    assert!(row[..3].iter().all(|a| (0.0..=90.).contains(a)), "{digit}");
                    assert!(row[3].abs() <= 22.);
                }
            }
        }
    }

    #[test]
    fn a_point_keeps_the_index_straight_and_curls_the_rest() {
        let hand = sample(&stroke(Form::Point, 0.5), 1, 0.6)[1].unwrap();
        assert!(hand.digits[0][1] < 2.);
        assert!(hand.digits[1..4].iter().all(|row| row[1] > 50.));
    }

    #[test]
    fn every_stroke_rises_from_rest_without_a_jump_and_stays_finite() {
        for form in FORMS {
            for range in [0., 1.] {
                for lead in [0, 1] {
                    let stroke = stroke(form, range);
                    for edge in [0., 1.5, -1., 9., f32::NAN, f32::INFINITY] {
                        assert_eq!(sample(&stroke, lead, edge), [None; 2]);
                    }
                    let mut last = [[Quat::IDENTITY; 3]; 2];
                    for tick in 1..90 {
                        let hands = sample(&stroke, lead, tick as f32 / HZ);
                        assert!(hands[lead].is_some());
                        assert_eq!(hands[1 - lead].is_some(), form.two_handed());
                        for (side, hand) in hands.into_iter().enumerate() {
                            let Some(hand) = hand else { continue };
                            assert!(hand.weights.iter().all(|w| (0.0..=1.).contains(w)));
                            assert!(hand.digits.as_flattened().iter().all(|a| a.is_finite()));
                            for (k, q) in [hand.upper, hand.lower, hand.wrist].iter().enumerate() {
                                assert!(q.is_finite() && q.is_normalized());
                                let shown = Quat::IDENTITY.slerp(*q, hand.weights[k]);
                                let step = shown.angle_between(last[side][k]);
                                assert!(step < 0.2, "{form:?} {k} tick {tick} {step}");
                                last[side][k] = shown;
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_short_beat_keeps_its_dip_and_recovery_at_frame_rate() {
        let mut beat = stroke(Form::Beat, 0.8);
        (beat.duration, beat.until) = (MIN_S, MIN_S);
        for side in [0, 1] {
            let rest = target(Form::Beat, side, side, 0.8, 0.).lower;
            // How far the forearm aims below the held direction, frame by frame.
            let dip = |time: f32| {
                sample(&beat, side, time)[side].map_or(0., |hand| {
                    let along = Vec3::X * if side == 0 { 1. } else { -1. };
                    rest.y - (hand.upper * hand.lower * along).y
                })
            };
            let dips: [f32; 51] = std::array::from_fn(|i| dip((i + 1) as f32 / HZ));
            let peak = (0..51)
                .max_by(|&a, &b| dips[a].total_cmp(&dips[b]))
                .unwrap();
            assert!(dips[peak] > 0.2, "{}", dips[peak]);
            assert!(dips[peak - 12].abs() < 0.05 && dips[peak + 12].abs() < 0.05);
        }
    }

    #[test]
    fn a_hold_extends_without_slowing_or_replaying_the_stroke() {
        let short = stroke(Form::Beat, 0.5);
        let held = Stroke {
            until: 2.5,
            ..short
        };
        assert_eq!(sample(&short, 1, 0.3), sample(&held, 1, 0.3));
        assert_eq!(sample(&held, 1, 1.6), sample(&held, 1, 1.9));
        assert!(sample(&held, 1, 1.6)[1].unwrap().weights[0] > 0.999);
    }

    /// Sample rates the final recovery is held to.
    const RATES: [f32; 3] = [30., 60., 120.];

    fn spanned(form: Form, duration: f32, until: f32) -> Stroke {
        Stroke {
            duration,
            until,
            ..stroke(form, 1.)
        }
    }

    fn ticks(stroke: &Stroke, hz: f32) -> impl Iterator<Item = f32> {
        let end = stroke.until;
        (0..)
            .map(move |i| i as f32 / hz)
            .take_while(move |&t| t < end)
    }

    #[test]
    fn a_short_or_crowded_last_stroke_keeps_every_pose() {
        // Under 800 ms, or long enough but with a finger still rising when its
        // recovery would have to start.
        let kept = [
            (0.4, 0.799),
            (0.7, 0.7),
            (0.79, 0.79),
            (MIN_S, MIN_S),
            (1.0, 1.0),
            (1.2, 1.2),
        ];
        for (duration, until) in kept {
            for form in FORMS {
                let stroke = spanned(form, duration, until);
                for hz in RATES {
                    for lead in [0, 1] {
                        for t in ticks(&stroke, hz) {
                            assert_eq!(
                                sample_final(&stroke, lead, t),
                                sample(&stroke, lead, t),
                                "{form:?} {duration} {until} {hz} Hz at {t}"
                            );
                        }
                    }
                }
            }
        }
        // The span bound itself, on a stroke quick enough to have room.
        assert_eq!(lead_out(&spanned(Form::Palm, 0.4, 0.8), TURN_LEAD_S), 0.12);
        assert_eq!(lead_out(&spanned(Form::Palm, 0.4, 0.799), TURN_LEAD_S), 0.);
    }

    #[test]
    fn a_long_last_stroke_is_down_early_without_a_wrist_jump() {
        // Plain strokes and held ones. `plan` makes none quicker than `MIN_S`,
        // and a quicker wrist already steps past the limit on its own.
        let spans = [(MIN_S, 1.1), (1.3, 1.3), (1.5, 1.5), (MIN_S, 2.5), (4., 4.)];
        for hz in RATES {
            let (mut jump, mut residual, mut before) = (0_f32, 0_f32, 0_f32);
            for (duration, until) in spans {
                let (rise, fall) = ramps(duration);
                let lag = LAGS[LAGS.len() - 1];
                for form in FORMS {
                    let stroke = spanned(form, duration, until);
                    assert_eq!(lead_out(&stroke, TURN_LEAD_S), TURN_LEAD_S);
                    let down = until - TURN_LEAD_S;
                    assert!(down - (fall + lag) > lag + rise);
                    for lead in [0, 1] {
                        let mut last = [Quat::IDENTITY; 2];
                        for t in ticks(&stroke, hz).chain([until - 1e-4]) {
                            let hands = sample_final(&stroke, lead, t);
                            // Nothing moves until the earlier recovery starts.
                            if t <= down - (fall + lag) {
                                assert_eq!(hands, sample(&stroke, lead, t));
                            }
                            for side in [0, 1] {
                                let Some(hand) = hands[side] else { continue };
                                let shown = Quat::IDENTITY.slerp(hand.wrist, hand.weights[2]);
                                if t > 0. && t < until - 1e-4 {
                                    jump = jump.max(shown.angle_between(last[side]));
                                }
                                last[side] = shown;
                                let weight = hand.weights.into_iter().fold(0., f32::max);
                                if t >= down {
                                    residual = residual.max(weight);
                                }
                            }
                        }
                        // What the unchanged recovery still shows at that time.
                        let old = sample(&stroke, lead, down)[lead].unwrap().weights;
                        before = old.into_iter().fold(before, f32::max);
                    }
                }
            }
            // The same motion in degrees per 60 Hz frame at every rate.
            let per_frame = jump.to_degrees() * hz / 60.;
            eprintln!(
                "{hz} Hz: wrist step {:.3} deg, {per_frame:.3} deg per 1/60 s; \
                 weight from 120 ms before the end {residual:.6}, was {before:.6}",
                jump.to_degrees()
            );
            assert!(per_frame <= 5., "{hz} Hz {per_frame}");
            assert!(residual <= 0.01, "{hz} Hz {residual}");
        }
    }

    #[test]
    fn phrases_follow_punctuation_and_cover_the_line() {
        let forms = |line: &str| {
            let phrase = plan(line);
            let mut forms = [None; STROKES];
            for (slot, s) in forms.iter_mut().zip(phrase.strokes()) {
                *slot = Some(s.form);
            }
            forms
        };
        use Form::*;
        assert_eq!(forms("Ok."), [None; 4]);
        assert_eq!(forms(""), [None; 4]);
        assert_eq!(
            forms("Welcome to the valley!"),
            [Some(Beat), None, None, None]
        );
        assert_eq!(
            forms("What lies beyond the ridge?"),
            [Some(Palm), None, None, None]
        );
        for dots in ["……", "..."] {
            let line = format!("Let me think about it{dots} The river runs east, past the mill.");
            assert_eq!(forms(&line), [Some(Path), Some(Beat), Some(Palm), None]);
        }
        for line in [
            "Hello, traveler. Take your time.",
            "こんにちは、旅の方。どうぞごゆっくり。",
            "One two three. Four five six. Seven eight nine. Ten eleven. Twelve.",
        ] {
            let phrase = plan(line);
            let strokes = phrase.strokes();
            assert!(!strokes.is_empty(), "{line}");
            assert!(strokes.iter().all(|s| s.duration >= MIN_S));
            assert!(strokes.windows(2).all(|w| w[0].until <= w[1].at + 1e-5));
            assert!((phrase.end_s() - crate::viseme::duration(line)).abs() < 1e-3);
        }
    }

    #[test]
    fn out_of_range_strokes_are_bounded() {
        let wild = |range, emphasis| Stroke {
            range,
            emphasis,
            ..stroke(Form::Beat, 0.)
        };
        let at = |stroke| sample(&stroke, 1, 0.6);
        assert_eq!(at(wild(9., 9.)), at(wild(1., 1.)));
        assert_eq!(at(wild(-9., -9.)), at(wild(0., 0.)));
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(at(wild(bad, bad)), at(wild(0., 0.)));
        }
    }

    #[test]
    fn planning_and_sampling_never_allocate() {
        let count = crate::heap::allocs(|| {
            let phrase = plan("Hello, traveler. Take your time! Why hurry? Well……");
            for form in FORMS {
                for tick in 0..90 {
                    std::hint::black_box(sample(&stroke(form, 0.5), 1, tick as f32 / HZ));
                }
            }
            std::hint::black_box(phrase);
        });
        assert_eq!(count, 0);
    }
}
