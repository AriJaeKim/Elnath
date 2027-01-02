//! Presentation only. Accepted interactions cue the addressed resident.
use crate::{Resident, viseme, voice::Voice};
use bevy::prelude::*;
use bevy_vrm1::prelude::*;

#[derive(Message, Clone)]
pub struct Reply {
    pub slot: usize,
    pub line: String,
    pub happy: bool,
}

const BLINK: &str = "blink";
/// F6 steps through these, then back to neutral.
const PREVIEWS: [&str; 5] = ["happy", "relaxed", "surprised", "angry", "sad"];
const PREVIEW_EASE_S: f32 = 0.16;
const HAPPY: usize = 0;
const RELAXED: usize = 1;
const SURPRISED: usize = 2;
const ANGRY: usize = 3;
const SAD: usize = 4;

/// Part of the lip and jaw travel each emotion uses at full weight, in PREVIEWS
/// order. Speech gets the rest.
const MOUTH_SHARE: [f32; PREVIEWS.len()] = [0.6, 0.35, 0.8, 0.5, 0.5];

/// Largest eye rotation from rest. Anime irises are large and sit close to the
/// lids, so upward travel is the smallest.
const GAZE_INNER_DEG: f32 = 12.;
const GAZE_OUTER_DEG: f32 = 15.;
const GAZE_DOWN_DEG: f32 = 12.;
const GAZE_UP_DEG: f32 = 10.;
/// Bilateral upper-eyelid follow coupled to normalized downward eye pitch.
const GAZE_LID_FOLLOW_RATIO: f32 = 0.24;
/// Oculomotor upper-eyelid tracking time constant, in seconds.
const GAZE_LID_EASE_S: f32 = 0.06;
const BLINK_DURATION_S: f64 = 0.232;
// Bound the number of random intervals consumed after a suspended frame.
const MAX_BLINK_CATCH_UP_S: f32 = 60.;
/// Minimum single-step gaze shift that can trigger a saccadic blink, in degrees.
const SACCADE_BLINK_THRESHOLD_DEG: f32 = 22.;
/// Refractory cooldown after a saccadic blink so rapid gaze jumps never strobe.
const SACCADE_BLINK_COOLDOWN_S: f32 = 0.65;
/// Deterministic LCG saccadic blink probability from threshold up to large shifts.
const SACCADE_BLINK_MIN_PROB: f32 = 0.7;
const SACCADE_BLINK_MAX_PROB: f32 = 0.95;
const SACCADE_BLINK_SPAN_DEG: f32 = 45.;
/// Separates the saccade stream from the idle blink stream of the same actor.
const SACCADE_STREAM: u32 = 0x5eed_b11c;
/// Subtle bilateral FACS AU6 (orbicularis oculi cheek-raise / eye-smile)
/// coupled to `happy`. Clamped safely below full closure so eyes stay readable.
const AU6_CHEEK_RATIO: f32 = 0.22;
const AU6_CHEEK_MAX: f32 = 0.22;
const AU6_LID_RATIO: f32 = 0.14;
const AU6_LID_MAX: f32 = 0.14;
/// Hard ceiling on combined non-blink upper-lid closure (view + gaze follow + AU6).
const MAX_PASSIVE_LID: f32 = 0.35;

/// Corrections of the drawing for the side it is seen from, left then right.
/// The lids are standard VRM expressions. The rest are optional shapes a rig may
/// author under these names. A rig without a name never gets it.
const VIEW_NAMES: [&str; 6] = [
    "blinkLeft",
    "blinkRight",
    "viewBrowLeft",
    "viewBrowRight",
    "viewCheekLeft",
    "viewCheekRight",
];
/// Most of one lid for a turned head, and for a camera under the chin.
const VIEW_LID_TURN: f32 = 0.07;
const VIEW_LID_UNDER: f32 = 0.03;
const VIEW_BROW: f32 = 0.2;
const VIEW_CHEEK: f32 = 0.3;
/// The far side is corrected in full at a three-quarter view and no longer at
/// a view from behind the ear, where it cannot be seen.
const VIEW_TURN_DEG: [f32; 2] = [12., 45.];
const VIEW_LOST_DEG: [f32; 2] = [75., 105.];
const VIEW_UNDER_DEG: [f32; 2] = [10., 40.];
/// Time constant that hides a camera cut.
const VIEW_EASE_S: f32 = 0.1;

/// Smooth 0 to 1 between two angles in degrees.
fn ramp([from, to]: [f32; 2], angle_deg: f32) -> f32 {
    let t = ((angle_deg - from) / (to - from)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// Weights in VIEW_NAMES order for a camera at `eye` in the frame of the head:
/// +X is the actor's left, +Z ahead. An unusable direction corrects nothing.
fn view_correction(eye: Vec3) -> [f32; VIEW_NAMES.len()] {
    let Some(eye) = eye.try_normalize() else {
        return default();
    };
    let yaw_deg = eye.x.atan2(eye.z).to_degrees();
    let pitch_deg = eye.y.clamp(-1., 1.).asin().to_degrees();
    let seen = 1. - ramp(VIEW_LOST_DEG, yaw_deg.abs());
    let turned = ramp(VIEW_TURN_DEG, yaw_deg.abs()) * seen;
    // Seen from the actor's left, the right side is the far one.
    let far = if yaw_deg > 0. {
        [0., turned]
    } else {
        [turned, 0.]
    };
    let under = ramp(VIEW_UNDER_DEG, -pitch_deg) * seen * VIEW_LID_UNDER;
    let [left, right] = far;
    [
        left * VIEW_LID_TURN + under,
        right * VIEW_LID_TURN + under,
        left * VIEW_BROW,
        right * VIEW_BROW,
        left * VIEW_CHEEK,
        right * VIEW_CHEEK,
    ]
}

/// Bilateral upper-eyelid follow for a gaze target in the head's local frame
/// (+X left, +Y up, +Z ahead). Normalized downward pitch couples at `0.24x`.
fn gaze_lid_follow(gaze: Vec3) -> f32 {
    let Some(dir) = gaze.try_normalize() else {
        return 0.;
    };
    if dir.z < 0. {
        return 0.;
    }
    let pitch_deg = dir.y.clamp(-1., 1.).asin().to_degrees();
    let down_norm = (-pitch_deg / GAZE_DOWN_DEG).clamp(0., 1.);
    down_norm * GAZE_LID_FOLLOW_RATIO
}

/// Downward work-focus gaze vector in head-local space for `Gather`/`Craft`.
fn work_down_gaze() -> Vec3 {
    let pitch = GAZE_DOWN_DEG.to_radians();
    Vec3::new(0., -pitch.sin(), pitch.cos())
}

/// Deterministic saccadic blink probability for a gaze shift angle in degrees.
fn saccade_blink_probability(jump_deg: f32) -> f32 {
    if !jump_deg.is_finite() || jump_deg <= SACCADE_BLINK_THRESHOLD_DEG {
        return 0.;
    }
    let t = ((jump_deg - SACCADE_BLINK_THRESHOLD_DEG) / SACCADE_BLINK_SPAN_DEG).clamp(0., 1.);
    SACCADE_BLINK_MIN_PROB + t * (SACCADE_BLINK_MAX_PROB - SACCADE_BLINK_MIN_PROB)
}

/// Arbitrated face weights plus bilateral FACS AU6 eye-smile coupling.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Arbitrated {
    face: Face,
    /// Bilateral AU6 cheek-raise weight in `[0, AU6_CHEEK_MAX]`.
    au6_cheek: f32,
    /// Bilateral AU6 eye-smile squint in `[0, AU6_LID_MAX]`, yielded to blinks,
    /// `surprised`, and authored `overrideBlink` rules so eyes never over-close.
    au6_lid: f32,
}

/// A usable weight. NaN and infinity rest the channel.
fn unit(weight: f32) -> f32 {
    if weight.is_finite() {
        weight.clamp(0., 1.)
    } else {
        0.
    }
}

/// Weights that are safe to apply together.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Face {
    emotions: [f32; PREVIEWS.len()],
    blink: f32,
    vowels: viseme::Weights,
}

impl Face {
    /// Resolves conflicts between channels that move the same part of the face.
    /// A channel without a competitor passes through unchanged. The importer
    /// applies the author's overrides later, so they are left to do their part.
    fn arbitrate(self, settings: Option<&ExpressionSettings>) -> Self {
        let mut emotions = self.emotions.map(unit);
        let blink = unit(self.blink);
        let vowels = self.vowels.map(unit);

        // A smile and a frown pull the lips and brows in opposite directions.
        // Each keeps its share of the pair, so the stronger one leads and equal
        // ones meet halfway.
        let smile = emotions[HAPPY] + emotions[RELAXED];
        let frown = emotions[ANGRY] + emotions[SAD];
        if smile > 0. && frown > 0. {
            for (side, group) in [(smile, [HAPPY, RELAXED]), (frown, [ANGRY, SAD])] {
                for i in group {
                    emotions[i] *= side / (smile + frown);
                }
            }
        }
        let total = emotions.iter().sum::<f32>().max(1.);
        emotions = emotions.map(|weight| weight / total);

        // Closing lids push the raised ones down, as far as the author lets the
        // blink through.
        let before = Passes::of(&emotions, settings);
        let mut lowered = emotions;
        lowered[SURPRISED] *= 1. - blink * before.blink;
        // The importer sees the lowered weight and would relax the author's
        // suppression for the length of the blink. Take that out in advance.
        let after = Passes::of(&lowered, settings);
        let keep = |before: f32, after: f32| if after > 0. { before / after } else { 1. };

        // Lips and jaw have one range of travel. Quiet vowels fit beside a
        // smile. Wide ones stop at the room that is left.
        let taken: f32 = (0..PREVIEWS.len())
            .filter(|&i| {
                authored(settings, i)
                    .is_none_or(|s| s.override_mouth == ExpressionOverrideType::None)
            })
            .map(|i| emotions[i] * MOUTH_SHARE[i])
            .sum();
        let open: f32 = vowels.iter().sum();
        let room = 1. - taken;
        let fit = if open > room { room / open } else { 1. };
        let speech = fit * keep(before.mouth, after.mouth);
        Self {
            emotions: lowered,
            blink: blink * keep(before.blink, after.blink),
            vowels: vowels.map(|weight| weight * speech),
        }
    }

    /// Arbitrates core channels and derives bounded bilateral FACS AU6
    /// cheek-raise / eye-smile weights from the arbitrated `happy` channel.
    fn arbitrate_with_au6(self, settings: Option<&ExpressionSettings>) -> Arbitrated {
        let face = self.arbitrate(settings);
        let happy = face.emotions[HAPPY];
        let passes = Passes::of(&face.emotions, settings);
        // Wide-open surprise opposes orbicularis oculi cheek-raise.
        let open_eye = (1. - face.emotions[SURPRISED]).clamp(0., 1.);
        let au6_cheek = unit((happy * AU6_CHEEK_RATIO * open_eye).min(AU6_CHEEK_MAX));
        let lid_room = (1. - face.blink).clamp(0., 1.) * passes.blink;
        let au6_lid = unit((happy * AU6_LID_RATIO * open_eye).min(AU6_LID_MAX) * lid_room);
        Arbitrated {
            face,
            au6_cheek,
            au6_lid,
        }
    }
}

fn authored(settings: Option<&ExpressionSettings>, i: usize) -> Option<&ExpressionSetting> {
    settings?.0.get(PREVIEWS[i])
}

/// What the importer will leave of blinks and vowels under `overrideBlink` and
/// `overrideMouth`.
struct Passes {
    blink: f32,
    mouth: f32,
}

impl Passes {
    fn of(emotions: &[f32; PREVIEWS.len()], settings: Option<&ExpressionSettings>) -> Self {
        let [mut blink, mut mouth] = [0.; 2];
        for (i, &weight) in emotions.iter().enumerate() {
            if let Some(setting) = authored(settings, i) {
                let weight = if setting.is_binary {
                    f32::from(weight > 0.5)
                } else {
                    weight
                };
                blink += setting.override_blink.rate(weight);
                mouth += setting.override_mouth.rate(weight);
            }
        }
        Self {
            blink: 1. - blink.min(1.),
            mouth: 1. - mouth.min(1.),
        }
    }
}

#[derive(Component)]
pub struct Performance {
    seed: u32,
    /// Own LCG stream, so a gaze jump that loses its roll cannot move the idle
    /// blink schedule.
    saccade_seed: u32,
    // Every name this writes, allocated once. Releasing an override returns its
    // name here, so authored idle tracks stay unmasked without a new `String`.
    blink_key: String,
    vowel_keys: [String; viseme::NAMES.len()],
    preview_keys: [String; PREVIEWS.len()],
    view_keys: [String; VIEW_NAMES.len()],
    /// Which corrections hold an override this performance wrote.
    view_owned: [bool; VIEW_NAMES.len()],
    // Signed phase, negative while waiting. Accumulate in f64 so small frame
    // steps do not lose precision against the multi-second wait.
    blink_s: f64,
    speech_s: f32,
    duration_s: f32,
    line: String,
    happy: bool,
    mood: f32,
    mouth: viseme::Weights,
    // Index into PREVIEWS. None is neutral.
    preview: Option<usize>,
    previews: [f32; PREVIEWS.len()],
    /// Least weight of "relaxed", already eased. Leaves the F6 choice alone.
    pub(crate) calm: f32,
    /// The camera from the head, in the frame of the head. None when nobody looks.
    eye: Option<Vec3>,
    /// Gaze target in the head's local frame (+X left, +Y up, +Z ahead). Falls
    /// back to `eye` when unset.
    gaze: Option<Vec3>,
    /// Normalized previous gaze direction for saccadic blink detection.
    prev_gaze_dir: Option<Vec3>,
    /// Remaining refractory cooldown after a saccadic blink, in seconds.
    saccade_cooldown_s: f32,
    /// Eased bilateral upper-eyelid follow from downward eye pitch.
    gaze_lid: f32,
    view: [f32; VIEW_NAMES.len()],
}

/// An empty override map with room for every name a [`Performance`] writes, so
/// the first blink or vowel does not grow it. Twice the names, because a custom
/// rig removes and inserts them, and a map over half full grows to drop its
/// tombstones.
pub(crate) fn override_slots() -> ExpressionOverrides {
    const NAMES: usize = 1 + viseme::NAMES.len() + PREVIEWS.len() + VIEW_NAMES.len();
    let mut weights = ExpressionOverrides::default();
    weights.0.reserve(2 * NAMES);
    weights
}

impl Performance {
    pub(crate) fn seeded(seed: u32) -> Self {
        let mut face = Self {
            seed,
            saccade_seed: seed ^ SACCADE_STREAM,
            blink_key: BLINK.to_owned(),
            vowel_keys: viseme::NAMES.map(str::to_owned),
            preview_keys: PREVIEWS.map(str::to_owned),
            view_keys: VIEW_NAMES.map(str::to_owned),
            view_owned: default(),
            blink_s: 0.,
            speech_s: 0.,
            duration_s: 0.,
            line: String::new(),
            happy: false,
            mood: 0.,
            mouth: [0.; 5],
            preview: None,
            previews: default(),
            calm: 0.,
            eye: None,
            gaze: None,
            prev_gaze_dir: None,
            saccade_cooldown_s: 0.,
            gaze_lid: 0.,
            view: default(),
        };
        face.blink_s = -face.next_blink_delay_s();
        face
    }

    fn next_unit(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        *seed as f32 / u32::MAX as f32
    }

    pub fn say(&mut self, line: &str, happy: bool) {
        self.speech_s = 0.;
        line.clone_into(&mut self.line);
        self.duration_s = viseme::duration(line);
        self.happy = happy;
    }

    /// Shows the next preview, or returns to neutral after the last one.
    fn cycle(&mut self) -> &'static str {
        let next = self.preview.map_or(0, |i| i + 1);
        self.preview = (next < PREVIEWS.len()).then_some(next);
        self.preview.map_or("neutral", |i| PREVIEWS[i])
    }

    fn next_blink_delay_s(&mut self) -> f64 {
        f64::from(2.1 + 3.7 * Self::next_unit(&mut self.seed))
    }

    /// Triggers a deterministic LCG saccadic blink on rapid `> 22°` gaze jumps,
    /// guarded by `SACCADE_BLINK_COOLDOWN_S` so blinks never strobe.
    fn check_saccade_blink(&mut self, gaze_dir: Option<Vec3>, dt_s: f32) -> bool {
        self.saccade_cooldown_s = (self.saccade_cooldown_s - dt_s.max(0.)).max(0.);
        let mut triggered = false;
        if let (Some(prev), Some(curr)) = (self.prev_gaze_dir, gaze_dir) {
            let jump_deg = prev.dot(curr).clamp(-1., 1.).acos().to_degrees();
            if jump_deg > SACCADE_BLINK_THRESHOLD_DEG
                && self.saccade_cooldown_s <= 0.
                && self.blink_s < 0.
            {
                let prob = saccade_blink_probability(jump_deg);
                if Self::next_unit(&mut self.saccade_seed) < prob {
                    self.blink_s = 0.;
                    self.saccade_cooldown_s = SACCADE_BLINK_COOLDOWN_S;
                    triggered = true;
                }
            }
        }
        self.prev_gaze_dir = gaze_dir;
        triggered
    }

    fn blink(&mut self, dt_s: f32) -> f32 {
        if dt_s.is_finite() {
            self.blink_s += f64::from(dt_s.clamp(0., MAX_BLINK_CATCH_UP_S));
        }
        while self.blink_s >= BLINK_DURATION_S {
            self.blink_s -= BLINK_DURATION_S + self.next_blink_delay_s();
        }
        let phase_s = self.blink_s as f32;
        let ease = |t: f32| {
            let t = t.clamp(0., 1.);
            t * t * (3. - 2. * t)
        };
        ease(phase_s / 0.074) * (1. - ease((phase_s - 0.096) / 0.136))
    }

    pub(crate) fn advance(
        &mut self,
        dt_s: f32,
        audio: Option<viseme::VoiceFrame>,
        weights: &mut ExpressionOverrides,
        settings: Option<&ExpressionSettings>,
        custom: bool,
    ) {
        if !self.line.is_empty() {
            let target = viseme::syllable(&self.line, self.speech_s + dt_s * 0.5);
            viseme::damp(&mut self.mouth, target, dt_s);
        } else if let Some(viseme::VoiceFrame::Cued(pose)) = audio {
            // The sidecar already has a seekable envelope. Damping it again
            // would make the rendered pose depend on previous frame times.
            self.mouth = pose.map(unit);
        } else {
            let target = audio.map_or([0.; 5], |frame| frame.weights().map(unit));
            viseme::damp(&mut self.mouth, target, dt_s);
        }
        let active = !self.line.is_empty() && self.speech_s < self.duration_s;
        self.speech_s += dt_s;
        let goal = if active { 0.32 } else { 0. };
        self.mood += (goal - self.mood) * (1. - (-dt_s / 0.23).exp());
        if self.mood < 0.001 && !active {
            self.mood = 0.;
            self.line.clear();
        }
        let ease = 1. - (-dt_s / PREVIEW_EASE_S).exp();
        for (i, weight) in self.previews.iter_mut().enumerate() {
            let goal = f32::from(self.preview == Some(i));
            *weight += (goal - *weight) * ease;
            if goal == 0. && *weight < 0.001 {
                *weight = 0.;
            }
        }
        let mood = if self.happy { HAPPY } else { RELAXED };
        let mut emotions = self.previews;
        emotions[mood] = emotions[mood].max(self.mood);
        emotions[RELAXED] = emotions[RELAXED].max(self.calm);
        let gaze_dir = self.gaze.or(self.eye).and_then(|v| v.try_normalize());
        self.check_saccade_blink(gaze_dir, dt_s);
        let gaze_lid_goal = gaze_dir.map_or(0., gaze_lid_follow);
        let lid_ease = 1. - (-dt_s.max(0.) / GAZE_LID_EASE_S).exp();
        self.gaze_lid += (gaze_lid_goal - self.gaze_lid) * lid_ease;
        if gaze_lid_goal == 0. && self.gaze_lid < 0.001 {
            self.gaze_lid = 0.;
        }
        let asked = Face {
            emotions,
            blink: self.blink(dt_s),
            vowels: self.mouth,
        };
        let arbitrated = asked.arbitrate_with_au6(settings);
        let face = arbitrated.face;
        let mut set = |key: &mut String, name: &str, asked: f32, value: f32| {
            // A zero override masks a VRMA track. Release idle channels after
            // a blink or voice clip without touching unrelated expressions.
            // A channel that only yields to another one stays overridden.
            // Only a preview writes the last three, so every rig drops them.
            let release = custom || PREVIEWS[2..].contains(&name);
            if release && asked < 0.001 && !(audio.is_some() && viseme::NAMES.contains(&name)) {
                if let Some((released, _)) = weights.0.remove_entry(name) {
                    *key = released;
                }
            } else if let Some(slot) = weights.0.get_mut(name) {
                *slot = value;
            } else {
                if key.is_empty() {
                    key.push_str(name);
                }
                weights.0.insert(std::mem::take(key), value);
            }
        };
        for (i, name) in viseme::NAMES.into_iter().enumerate() {
            set(
                &mut self.vowel_keys[i],
                name,
                asked.vowels[i],
                face.vowels[i],
            );
        }
        set(&mut self.blink_key, BLINK, asked.blink, face.blink);
        for (i, name) in PREVIEWS.into_iter().enumerate() {
            set(
                &mut self.preview_keys[i],
                name,
                asked.emotions[i],
                face.emotions[i],
            );
        }
        self.correct_view(dt_s, &arbitrated, weights, settings, custom);
    }

    /// Lays the view correction, oculomotor gaze-lid follow, and FACS AU6
    /// eye-smile under blinks and emotions, which move the same lids, brows and
    /// cheeks. A custom rig gets an idle name back, so its authored gestures
    /// show again. The key is kept, so a moving camera does not allocate.
    fn correct_view(
        &mut self,
        dt_s: f32,
        arbitrated: &Arbitrated,
        weights: &mut ExpressionOverrides,
        settings: Option<&ExpressionSettings>,
        custom: bool,
    ) {
        let face = &arbitrated.face;
        let goal = self.eye.map_or(default(), view_correction);
        let ease = 1. - (-dt_s.max(0.) / VIEW_EASE_S).exp();
        let calm = 1. - face.emotions.iter().sum::<f32>().min(1.);
        let Some(settings) = settings else {
            return;
        };
        let passes = Passes::of(&face.emotions, Some(settings));
        let lid_room = (1. - face.blink).clamp(0., 1.) * passes.blink;
        let open_eye = (1. - face.emotions[SURPRISED]).clamp(0., 1.);
        for (i, name) in VIEW_NAMES.into_iter().enumerate() {
            self.view[i] += (goal[i] - self.view[i]) * ease;
            let value = if i < 2 {
                let passive = (self.view[i] * calm + self.gaze_lid * open_eye) * lid_room
                    + arbitrated.au6_lid;
                unit(passive.min(MAX_PASSIVE_LID * lid_room))
            } else if i >= 4 {
                unit((self.view[i] * calm + arbitrated.au6_cheek).min(VIEW_CHEEK))
            } else {
                unit(self.view[i] * calm)
            };
            // What is asked for, before blinks and emotions take it away. A
            // correction that only yields to them stays overridden.
            let happy = face.emotions[HAPPY];
            let asked = match i {
                0 | 1 => self.view[i].max(self.gaze_lid).max(happy * AU6_LID_RATIO),
                4 | 5 => self.view[i].max(happy * AU6_CHEEK_RATIO),
                _ => self.view[i],
            };
            let key = &mut self.view_keys[i];
            let owned = &mut self.view_owned[i];
            if custom && asked < 0.001 {
                if std::mem::take(owned)
                    && let Some((released, _)) = weights.0.remove_entry(name)
                {
                    *key = released;
                }
            } else if let Some(slot) = weights.0.get_mut(name) {
                *slot = value;
                *owned = true;
            } else if (custom || value > 0.001) && settings.0.contains_key(name) {
                // A custom rig gets here only when asked, so a suppressed
                // correction takes its name back and masks the authored track.
                if key.is_empty() {
                    key.push_str(name);
                }
                weights.0.insert(std::mem::take(key), value);
                *owned = true;
            }
        }
    }
}

pub fn register(app: &mut App) {
    app.add_message::<Reply>()
        .add_systems(PreUpdate, preview.after(bevy::input::InputSystems))
        .add_systems(Update, animate)
        .add_systems(PostUpdate, clamp_gaze.before(VrmSystemSets::GazeControl));
}

/// The importer turns the eyes by at most `outputScale` degrees and divides by
/// `inputMaxValue` unchecked. Bound both as a rig arrives.
fn clamp_gaze(mut rigs: Query<&mut LookAtProperties, Changed<LookAtProperties>>) {
    for mut rig in &mut rigs {
        // An expression rig stores morph weights here, not degrees.
        if rig.r#type != LookAtType::Bone {
            continue;
        }
        let rig = &mut *rig;
        for (range, limit_deg) in [
            (&mut rig.range_map_horizontal_inner, GAZE_INNER_DEG),
            (&mut rig.range_map_horizontal_outer, GAZE_OUTER_DEG),
            (&mut rig.range_map_vertical_down, GAZE_DOWN_DEG),
            (&mut rig.range_map_vertical_up, GAZE_UP_DEG),
        ] {
            if !range.input_max_value.is_finite() || range.input_max_value <= 0. {
                range.input_max_value = RangeMap::default().input_max_value;
            }
            range.output_scale = if range.output_scale.is_finite() {
                range.output_scale.clamp(-limit_deg, limit_deg)
            } else {
                0.
            };
        }
    }
}

fn preview(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mut faces: Query<&mut Performance, With<crate::avatar::PlayerRig>>,
) {
    if keys.is_some_and(|keys| keys.just_pressed(KeyCode::F6)) {
        for mut face in &mut faces {
            // Outside the macro, which skips its arguments when logs are off.
            let name = face.cycle();
            info!("Traveler expression preview: {name}");
        }
    }
}

type FaceRig = (
    &'static ChildOf,
    &'static mut Performance,
    &'static mut ExpressionOverrides,
    Option<&'static ExpressionSettings>,
    Has<crate::silk::CustomAvatar>,
    Has<crate::avatar::PlayerRig>,
    Option<&'static crate::locomotion::Skeleton>,
    Option<&'static LookAt>,
    Option<(&'static AudioPlayer<Voice>, &'static AudioSink)>,
);

#[allow(clippy::too_many_arguments)]
fn animate(
    time: Res<Time>,
    residents: Query<&Resident>,
    mut cues: MessageReader<Reply>,
    mut roots: Query<FaceRig>,
    voices: Option<Res<Assets<Voice>>>,
    journal: Option<Res<crate::live::RegionJournal>>,
    snapshot: Option<Res<crate::online::Snapshot>>,
    cameras: Query<(&Camera, &GlobalTransform), With<Camera3d>>,
    globals: Query<&GlobalTransform>,
) {
    // Both transforms are from the last frame, which the easing hides.
    let eye = cameras
        .iter()
        .find(|(camera, _)| camera.is_active)
        .map(|(_, at)| at.translation());
    let player_work = journal
        .as_deref()
        .and_then(|j| j.sim().task(0).map(|(task, _)| task))
        .or_else(|| {
            snapshot
                .as_deref()
                .and_then(|s| s.owner.task.map(|(task, _)| task))
        });
    let looking_down_for_work = matches!(
        player_work,
        Some(elnath_sim::Task::Gather | elnath_sim::Task::Craft(_))
    );
    for cue in cues.read() {
        for (actor, mut face, ..) in &mut roots {
            if residents
                .get(actor.parent())
                .is_ok_and(|r| r.slot == cue.slot)
            {
                face.say(&cue.line, cue.happy);
            }
        }
    }
    for (_, mut face, mut weights, settings, custom, is_player, skeleton, look_at, playing) in
        &mut roots
    {
        let audio = playing
            .and_then(|(clip, sink)| Some(voices.as_ref()?.get(&clip.0)?.at(sink.position())));
        if let Some(frame) = audio
            && frame.weights().iter().sum::<f32>() > 0.1
        {
            info_once!("PCM playhead produced active VRM vowel weights");
        }
        face.eye = eye
            .zip(skeleton)
            .and_then(|(eye, rig)| rig.seen_from(eye, |bone| globals.get(bone).ok().copied()));
        face.gaze = if is_player && looking_down_for_work {
            Some(work_down_gaze())
        } else if let (Some(LookAt::Target(target)), Some(rig)) = (look_at, skeleton) {
            globals
                .get(*target)
                .ok()
                .and_then(|at| {
                    rig.seen_from(at.translation(), |bone| globals.get(bone).ok().copied())
                })
                .or(face.eye)
        } else {
            face.eye
        };
        face.advance(time.delta_secs(), audio, &mut weights, settings, custom);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn cued_vowels_ignore_frame_history_and_release() {
        let mut face = Performance::seeded(0);
        let mut weights = ExpressionOverrides::default();
        let pose = [0.5, 0., 0.475, 0., 0.];
        for dt in [0.001, 0.25, 0.] {
            face.mouth = [0., 1., 0., 0., 0.];
            face.advance(
                dt,
                Some(viseme::VoiceFrame::Cued(pose)),
                &mut weights,
                None,
                true,
            );
            assert_eq!(viseme::NAMES.map(|name| weights.0[name]), pose);
        }
        face.advance(
            0.01,
            Some(viseme::VoiceFrame::Cued([0.; 5])),
            &mut weights,
            None,
            true,
        );
        assert_eq!(viseme::NAMES.map(|name| weights.0[name]), [0.; 5]);
        face.advance(0.01, None, &mut weights, None, true);
        assert!(
            viseme::NAMES
                .iter()
                .all(|name| !weights.0.contains_key(*name))
        );
    }

    #[test]
    fn a_long_reply_keeps_its_final_vowel_and_then_releases() {
        let mut face = Performance::seeded(0);
        let mut weights = ExpressionOverrides::default();
        let line = "Aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        face.say(line, false);
        for _ in 0..36 {
            face.advance(0.1, None, &mut weights, None, false);
        }
        assert!(weights.0["aa"] > 0.8);
        for _ in 0..30 {
            face.advance(0.1, None, &mut weights, None, false);
        }
        assert!(face.line.is_empty());
        assert!(weights.0["aa"] < 0.001);
    }

    #[test]
    fn custom_blink_and_voice_release_authored_tracks() {
        let mut face = Performance::seeded(0);
        let mut weights = ExpressionOverrides::default();
        weights.0.insert("custom".into(), 0.);
        face.blink_s = 0.;
        face.advance(
            0.08,
            Some(viseme::VoiceFrame::Spectrum([1., 0., 0., 0., 0.])),
            &mut weights,
            None,
            true,
        );
        assert_eq!(weights.0["blink"], 1.);
        assert!(weights.0["aa"] > 0.8);
        assert_eq!(weights.0["oh"], 0.);
        for _ in 0..8 {
            face.advance(0.1, None, &mut weights, None, true);
        }
        assert_eq!(weights.0.len(), 1);
        assert_eq!(weights.0["custom"], 0.);
    }

    #[test]
    fn preview_cycles_one_expression_at_a_time_and_releases_a_custom_rig() {
        let mut face = Performance::seeded(0);
        let mut weights = ExpressionOverrides::default();
        weights.0.insert("custom".into(), 0.);
        for (i, name) in PREVIEWS.into_iter().enumerate() {
            let before = weights.0.clone();
            assert_eq!(face.cycle(), name);
            // The first frame blends, so a press never pops the face.
            face.blink_s = -10.;
            face.advance(1. / 60., None, &mut weights, None, true);
            assert!((0.05..0.2).contains(&weights.0[name]));
            for (old, value) in before.iter().filter(|(_, v)| **v > 0.5) {
                assert!((0.8..*value).contains(&weights.0[old]), "{old}");
            }
            for _ in 0..90 {
                face.advance(1. / 60., None, &mut weights, None, true);
                assert!(weights.0.values().all(|v| (0. ..=1.).contains(v)));
            }
            assert!(weights.0[name] > 0.99);
            // The previous preview is gone, not held at zero.
            assert_eq!(weights.0.len(), 2, "{:?}", weights.0);

            // Blinks and speech still play over the held face. Speech keeps to
            // the free part of the mouth, and only raised lids give way.
            face.blink_s = 0.;
            let voice = viseme::VoiceFrame::Cued([0.7, 0., 0., 0., 0.]);
            face.advance(0.08, Some(voice), &mut weights, None, true);
            assert_eq!(weights.0["blink"], 1.);
            let room = 1. - MOUTH_SHARE[i] * face.previews[i];
            assert!((weights.0["aa"] - room.min(0.7)).abs() < 1e-6, "{name}");
            if i == SURPRISED {
                // Held at zero, so a clip cannot raise the lids meanwhile.
                assert_eq!(weights.0[name], 0.);
            } else {
                assert!(weights.0[name] > 0.99);
            }
            face.blink_s = -10.;
            for _ in 0..90 {
                face.advance(1. / 60., None, &mut weights, None, true);
            }
            assert_eq!(weights.0.len(), 2, "{:?}", weights.0);
        }
        assert_eq!(face.cycle(), "neutral");
        for _ in 0..90 {
            face.advance(1. / 60., None, &mut weights, None, true);
        }
        assert_eq!(weights.0.len(), 1);
        assert_eq!(weights.0["custom"], 0.);
    }

    fn setting(
        category: &str,
        is_binary: bool,
        [override_blink, override_mouth]: [ExpressionOverrideType; 2],
    ) -> ExpressionSetting {
        // bevy_vrm1 does not export the category type, so reflection builds it.
        let category = bevy::reflect::enums::DynamicEnum::new(category, ());
        ExpressionSetting {
            is_binary,
            category: FromReflect::from_reflect(&category).unwrap(),
            override_blink,
            override_look_at: ExpressionOverrideType::None,
            override_mouth,
        }
    }

    /// A custom player whose `name` expression authors the given overrides.
    fn authored_rig(
        name: &str,
        overrides: [ExpressionOverrideType; 2],
        binary_blink: bool,
    ) -> (World, Entity) {
        let none = [ExpressionOverrideType::None; 2];
        let mut settings = ExpressionSettings::default();
        for preview in PREVIEWS {
            let authored = if preview == name { overrides } else { none };
            settings
                .0
                .insert(preview.into(), setting("Other", false, authored));
        }
        settings
            .0
            .insert("blink".into(), setting("Blink", binary_blink, none));
        settings
            .0
            .insert("aa".into(), setting("Mouth", false, none));
        let mut world = World::new();
        let mut keys = ButtonInput::<KeyCode>::default();
        keys.press(KeyCode::F6);
        world.insert_resource(keys);
        let root = world
            .spawn((
                crate::avatar::PlayerRig,
                Performance::seeded(0),
                ExpressionOverrides::default(),
                VrmExpressionWeights::default(),
                ExpressionMorphBinds::default(),
                EffectiveExpressionWeights::default(),
                settings,
            ))
            .id();
        (world, root)
    }

    fn press_f6(world: &mut World) {
        world.run_system_once(preview).unwrap();
    }

    /// Closes the eyes and voices "aa" for one frame, then runs the resolution
    /// pass from bevy_vrm1. Returns the requested preview weight, then the
    /// effective `name`, blink and "aa".
    fn blink_and_speak(world: &mut World, root: Entity, name: &str) -> [f32; 4] {
        let (mut face, mut weights, settings) = world
            .query::<(
                &mut Performance,
                &mut ExpressionOverrides,
                &ExpressionSettings,
            )>()
            .get_mut(world, root)
            .unwrap();
        face.blink_s = 0.;
        let voice = viseme::VoiceFrame::Cued([0.7, 0., 0., 0., 0.]);
        face.advance(0.08, Some(voice), &mut weights, Some(settings), true);
        let asked = face.previews[PREVIEWS.iter().position(|p| *p == name).unwrap()];
        world.run_system_once(apply_expression_morph_binds).unwrap();
        let effective = &world.get::<EffectiveExpressionWeights>(root).unwrap().0;
        let [shown, blink, open] = [name, "blink", "aa"].map(|name| effective[name]);
        [asked, shown, blink, open]
    }

    fn settle(world: &mut World, root: Entity) {
        let (mut face, mut weights) = world
            .query::<(&mut Performance, &mut ExpressionOverrides)>()
            .get_mut(world, root)
            .unwrap();
        for _ in 0..90 {
            face.advance(1. / 60., None, &mut weights, None, true);
        }
    }

    #[test]
    fn authored_overrides_decide_whether_a_preview_keeps_blinks_and_lip_sync() {
        use ExpressionOverrideType::{Blend, Block, None};
        let passes = |mode, weight: f32| match mode {
            None => 1.,
            Block => 0.,
            Blend => 1. - weight,
        };
        for (i, name) in PREVIEWS.into_iter().enumerate() {
            for blink in [None, Block, Blend] {
                for mouth in [None, Block, Blend] {
                    let case = format!("{name} blink {blink:?} mouth {mouth:?}");
                    let (mut world, root) = authored_rig(name, [blink, mouth], false);
                    // The author's rule sees the weight before the blink lowers
                    // it. Without a mouth rule, speech takes the free room.
                    let check = |[asked, shown, closed, open]: [f32; 4]| {
                        let kept = passes(blink, asked);
                        assert!((closed - kept).abs() < 1e-5, "{case}: {closed}");
                        let room = match mouth {
                            None => 1. - MOUTH_SHARE[i] * asked,
                            _ => 1.,
                        };
                        let voiced = room.min(0.7) * passes(mouth, asked);
                        assert!((open - voiced).abs() < 1e-5, "{case}: {open}");
                        let raised = if i == SURPRISED { 1. - kept } else { 1. };
                        assert!((shown - asked * raised).abs() < 1e-5, "{case}: {shown}");
                    };
                    let neutral = [0., 0., 1., 0.7];
                    assert_eq!(blink_and_speak(&mut world, root, name), neutral);
                    for _ in 0..=i {
                        press_f6(&mut world);
                    }

                    // Easing in: block already suppresses, blend is partial.
                    let eased = blink_and_speak(&mut world, root, name);
                    assert!((0.3..0.5).contains(&eased[0]), "{case}: {eased:?}");
                    check(eased);

                    // Held: blend suppresses almost as much as block.
                    settle(&mut world, root);
                    let held = blink_and_speak(&mut world, root, name);
                    assert!(held[0] > 0.99, "{case}: {held:?}");
                    check(held);

                    // Leaving the preview lifts the author's rules. The next
                    // preview has none and only takes its share of the mouth.
                    press_f6(&mut world);
                    settle(&mut world, root);
                    let [asked, shown, closed, open] = blink_and_speak(&mut world, root, name);
                    assert_eq!([asked, shown, closed], [0., 0., 1.], "{case}");
                    let taken = MOUTH_SHARE.get(i + 1).copied().unwrap_or_default();
                    assert!(
                        (open - (1. - taken).min(0.7)).abs() < 1e-3,
                        "{case}: {open}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_partly_blended_preview_drops_a_binary_blink() {
        use ExpressionOverrideType::{Blend, None};
        let (mut world, root) = authored_rig("happy", [Blend, None], true);
        let neutral = [0., 0., 1., 0.7];
        assert_eq!(blink_and_speak(&mut world, root, "happy"), neutral);
        press_f6(&mut world);
        let [_, shown, closed, open] = blink_and_speak(&mut world, root, "happy");
        assert!((0.3..0.5).contains(&shown));
        assert_eq!((closed, open), (0., 0.7));
    }

    const REST: Face = Face {
        emotions: [0.; PREVIEWS.len()],
        blink: 0.,
        vowels: [0.; 5],
    };

    fn feeling<const N: usize>(pairs: [(usize, f32); N]) -> Face {
        let mut face = REST;
        for (i, weight) in pairs {
            face.emotions[i] = weight;
        }
        face
    }

    fn mouth_load(face: &Face) -> f32 {
        let lips: f32 = face
            .emotions
            .iter()
            .zip(MOUTH_SHARE)
            .map(|(w, s)| w * s)
            .sum();
        lips + face.vowels.iter().sum::<f32>()
    }

    /// The limits every result keeps, whatever was asked for.
    fn assert_safe(face: &Face) {
        let Face {
            emotions,
            blink,
            vowels,
        } = face;
        for weight in emotions.iter().chain(vowels).chain([blink]) {
            assert!((0. ..=1.).contains(weight), "{face:?}");
        }
        const MAX: f32 = 1. + 1e-5;
        assert!(emotions.iter().sum::<f32>() <= MAX, "{face:?}");
        assert!(blink + emotions[SURPRISED] <= MAX, "{face:?}");
        assert!(mouth_load(face) <= MAX, "{face:?}");
    }

    #[test]
    fn a_channel_without_a_competitor_is_unchanged() {
        for weight in [0., 0.001, 0.32, 0.88, 1.] {
            for i in 0..PREVIEWS.len() {
                let face = feeling([(i, weight)]);
                assert_eq!(face.arbitrate(None), face);
                let mut vowels = [0.; 5];
                vowels[i] = weight;
                let face = Face { vowels, ..REST };
                assert_eq!(face.arbitrate(None), face);
            }
            let face = Face {
                blink: weight,
                ..REST
            };
            assert_eq!(face.arbitrate(None), face);
        }
    }

    #[test]
    fn a_blink_lowers_surprised_lids_and_gives_them_back() {
        let mut last = 1.;
        for step in 0..=100 {
            let blink = step as f32 / 100.;
            let asked = Face {
                blink,
                ..feeling([(SURPRISED, 1.)])
            };
            let face = asked.arbitrate(None);
            assert_safe(&face);
            assert_eq!(face.blink, blink);
            assert!(face.emotions[SURPRISED] <= last);
            assert!(last - face.emotions[SURPRISED] < 0.011);
            last = face.emotions[SURPRISED];
        }
        assert_eq!(last, 0.);
        // A smile keeps its lips while the eyes close.
        let asked = Face {
            blink: 1.,
            ..feeling([(HAPPY, 1.)])
        };
        assert_eq!(asked.arbitrate(None), asked);
    }

    #[test]
    fn opposed_emotions_share_the_face_and_trade_places_smoothly() {
        for smile in [HAPPY, RELAXED] {
            for frown in [ANGRY, SAD] {
                let even = feeling([(smile, 1.), (frown, 1.)]).arbitrate(None);
                assert_eq!(even, feeling([(smile, 0.5), (frown, 0.5)]));

                let led = feeling([(smile, 0.9), (frown, 0.3)]).arbitrate(None);
                // The stronger side leads by more than it asked for.
                assert!(led.emotions[smile] > 3. * led.emotions[frown]);

                let mut last = feeling([(smile, 1.)]);
                for step in 0..=100 {
                    let t = step as f32 / 100.;
                    let face = feeling([(smile, 1. - t), (frown, t)]).arbitrate(None);
                    assert_safe(&face);
                    assert!(face.emotions[smile] <= last.emotions[smile]);
                    assert!(face.emotions[frown] >= last.emotions[frown]);
                    for i in [smile, frown] {
                        assert!((face.emotions[i] - last.emotions[i]).abs() < 0.03);
                    }
                    last = face;
                }
                assert_eq!(last, feeling([(frown, 1.)]));
            }
        }
        // Neighbours on the same side only share the total.
        let both = feeling([(HAPPY, 1.), (RELAXED, 1.)]).arbitrate(None);
        assert_eq!(both, feeling([(HAPPY, 0.5), (RELAXED, 0.5)]));
    }

    #[test]
    fn vowels_stop_at_the_room_a_smile_leaves() {
        for (i, name) in viseme::NAMES.into_iter().enumerate() {
            for (emotion, share) in MOUTH_SHARE.into_iter().enumerate() {
                for step in 0..=20 {
                    let loud = step as f32 / 20.;
                    let mut asked = feeling([(emotion, 1.)]);
                    asked.vowels[i] = loud;
                    let face = asked.arbitrate(None);
                    assert_safe(&face);
                    assert_eq!(face.emotions, asked.emotions);
                    let room = 1. - share;
                    assert!((face.vowels[i] - loud.min(room)).abs() < 1e-6, "{name}");
                }
            }
        }
        // A blend keeps its shape when it has to shrink.
        let asked = Face {
            vowels: [0.6, 0., 0.3, 0., 0.],
            ..feeling([(HAPPY, 1.)])
        };
        let [aa, _, ou, _, _] = asked.arbitrate(None).vowels;
        assert!((aa + ou - 0.4).abs() < 1e-6 && (aa - 2. * ou).abs() < 1e-6);
        // A greeting's mild smile leaves a clear vowel. The speaking portrait
        // waits for more than 0.6.
        let asked = Face {
            vowels: [0.88, 0., 0., 0., 0.],
            ..feeling([(HAPPY, 0.32)])
        };
        assert!(asked.arbitrate(None).vowels[0] > 0.8);
    }

    #[test]
    fn every_combination_stays_in_range_including_invalid_weights() {
        let full = Face {
            emotions: [1.; PREVIEWS.len()],
            blink: 1.,
            vowels: [1.; 5],
        };
        let face = full.arbitrate(None);
        assert_safe(&face);
        assert_eq!((face.blink, face.emotions[SURPRISED]), (1., 0.));
        assert!(face.vowels.iter().all(|w| *w > 0.05), "{face:?}");

        const VALUES: [f32; 7] = [0., 0.4, 1., 7., -3., f32::NAN, f32::INFINITY];
        let n = VALUES.len();
        for code in 0..n.pow(7) {
            let pick = |digit: u32| VALUES[code / n.pow(digit) % n];
            let asked = Face {
                emotions: std::array::from_fn(|i| pick(i as u32)),
                blink: pick(5),
                vowels: [pick(6), pick(0), 0.2, pick(6), pick(3)],
            };
            let face = asked.arbitrate(None);
            assert_safe(&face);
            // Bit equality: the same request always gives the same face.
            assert_eq!(face, asked.arbitrate(None));
        }
        let bad = Face {
            emotions: [f32::NAN; PREVIEWS.len()],
            blink: f32::NEG_INFINITY,
            vowels: [f32::INFINITY; 5],
        };
        assert_eq!(bad.arbitrate(None), REST);
    }

    #[test]
    fn an_invalid_voice_frame_closes_the_mouth_without_sticking() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for frame in [viseme::VoiceFrame::Cued, viseme::VoiceFrame::Spectrum] {
                let mut face = Performance::seeded(0);
                let mut weights = ExpressionOverrides::default();
                face.advance(0.02, Some(frame([bad; 5])), &mut weights, None, true);
                assert_eq!(viseme::NAMES.map(|name| weights.0[name]), [0.; 5]);
                let voice = frame([0.7, 0., 0., 0., 0.]);
                face.advance(1., Some(voice), &mut weights, None, true);
                assert!((weights.0["aa"] - 0.7).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn held_open_eyes_keep_the_arbitrated_smile_and_speech() {
        let mut face = Performance::seeded(0);
        let mut weights = ExpressionOverrides::default();
        face.cycle();
        for _ in 0..90 {
            face.advance(1. / 60., None, &mut weights, None, false);
        }
        face.blink_s = 0.;
        let voice = viseme::VoiceFrame::Cued([1., 0., 0., 0., 0.]);
        face.advance(0.08, Some(voice), &mut weights, None, false);
        assert_eq!(weights.0["blink"], 1.);
        let mut world = World::new();
        let rig = world.spawn((crate::silk::Aster, weights.clone())).id();
        world
            .run_system_once(crate::qa::hold_eyes_open::<crate::silk::Aster>)
            .unwrap();
        weights.0.insert("blink".into(), 0.);
        assert_eq!(
            world.get::<ExpressionOverrides>(rig).unwrap().0,
            weights.0,
            "only the blink changes"
        );
        assert!((weights.0["aa"] - 0.4).abs() < 0.01);
    }

    fn look(input_max_value: f32, output_scale: f32, kind: LookAtType) -> LookAtProperties {
        let range = RangeMap {
            input_max_value,
            output_scale,
        };
        LookAtProperties {
            range_map_horizontal_inner: range,
            range_map_horizontal_outer: range,
            range_map_vertical_down: range,
            range_map_vertical_up: range,
            r#type: kind,
            ..default()
        }
    }

    fn ranges(rig: &LookAtProperties) -> [RangeMap; 4] {
        [
            rig.range_map_horizontal_inner,
            rig.range_map_horizontal_outer,
            rig.range_map_vertical_down,
            rig.range_map_vertical_up,
        ]
    }

    #[test]
    fn gaze_stays_inside_the_lids_for_any_authored_range() {
        const LIMITS: [f32; 4] = [GAZE_INNER_DEG, GAZE_OUTER_DEG, GAZE_DOWN_DEG, GAZE_UP_DEG];
        let mut app = App::new();
        register(&mut app);
        app.init_resource::<Time>();
        for input in [90., 5., 0., -10., f32::NAN, f32::INFINITY] {
            for output in [4., 10., 60., -60., f32::NAN, f32::INFINITY] {
                let rig = app
                    .world_mut()
                    .spawn(look(input, output, LookAtType::Bone))
                    .id();
                app.update();
                let safe = ranges(app.world().get(rig).unwrap());
                for (range, limit) in safe.into_iter().zip(LIMITS) {
                    // bevy_vrm1 maps an offset to degrees like this.
                    for offset in [0_f32, 1., 45., 90., 180.] {
                        let max = range.input_max_value;
                        let turn = offset.min(max) / max * range.output_scale;
                        assert!(turn.abs() <= limit, "{input} {output}: {turn}");
                    }
                    if output.is_finite() {
                        assert_eq!(range.output_scale, output.clamp(-limit, limit));
                    }
                }
                // A later edit is bounded too, before the next gaze pass.
                *app.world_mut().get_mut(rig).unwrap() = look(input, 500., LookAtType::Bone);
                app.update();
                let safe = ranges(app.world().get(rig).unwrap());
                assert_eq!(safe.map(|range| range.output_scale), LIMITS);
            }
        }
        // The bundled rigs use the VRM defaults, which already fit.
        let rig = app.world_mut().spawn(LookAtProperties::default()).id();
        // Expression ranges are morph weights. The importer ignores them.
        let morphs = app
            .world_mut()
            .spawn(look(90., 60., LookAtType::Expression))
            .id();
        app.update();
        let after = |id| ranges(app.world().get(id).unwrap());
        assert_eq!(after(rig), [RangeMap::default(); 4]);
        assert_eq!(after(morphs)[0].output_scale, 60.);
    }

    #[test]
    fn a_reply_does_not_weaken_a_preview_and_bundled_rigs_drop_unused_channels() {
        let mut face = Performance::seeded(0);
        let mut weights = ExpressionOverrides::default();
        face.cycle();
        for _ in 0..90 {
            face.advance(1. / 60., None, &mut weights, None, false);
        }
        face.say("Aaaaaaaaaaaaaaaaaaaa", true);
        for _ in 0..30 {
            face.advance(1. / 60., None, &mut weights, None, false);
            assert!(weights.0["happy"] > 0.99);
        }
        for name in &PREVIEWS[2..] {
            assert!(!weights.0.contains_key(*name));
        }
    }

    #[test]
    fn a_tea_break_shares_the_face_with_an_opposed_preview() {
        let mut face = Performance::seeded(0);
        let mut weights = ExpressionOverrides::default();
        face.calm = 0.6;
        face.advance(0., None, &mut weights, None, false);
        assert_eq!(weights.0["relaxed"], 0.6);
        for _ in 0..=ANGRY {
            face.cycle();
        }
        for _ in 0..240 {
            face.advance(1. / 60., None, &mut weights, None, false);
        }
        let shared = feeling([(RELAXED, 0.6), (ANGRY, 1.)]).arbitrate(None);
        for i in [RELAXED, ANGRY] {
            assert!((weights.0[PREVIEWS[i]] - shared.emotions[i]).abs() < 0.001);
        }
        face.calm = 0.;
        face.advance(0., None, &mut weights, None, false);
        assert_eq!(weights.0["relaxed"], 0.);
        assert!(weights.0["angry"] > 0.99);
    }

    fn seen(yaw_deg: f32, pitch_deg: f32) -> Vec3 {
        let (yaw, pitch) = (yaw_deg.to_radians(), pitch_deg.to_radians());
        3. * Vec3::new(
            yaw.sin() * pitch.cos(),
            pitch.sin(),
            yaw.cos() * pitch.cos(),
        )
    }

    pub(crate) fn view_settings(names: &[&str]) -> ExpressionSettings {
        let mut settings = ExpressionSettings::default();
        for name in names {
            let none = [ExpressionOverrideType::None; 2];
            settings
                .0
                .insert((*name).into(), setting("Other", false, none));
        }
        settings
    }

    #[test]
    fn the_view_correction_is_bounded_mirrored_and_continuous() {
        let limit = [
            VIEW_LID_TURN + VIEW_LID_UNDER,
            VIEW_LID_TURN + VIEW_LID_UNDER,
            VIEW_BROW,
            VIEW_BROW,
            VIEW_CHEEK,
            VIEW_CHEEK,
        ];
        assert_eq!(view_correction(seen(0., 0.)), [0.; 6]);
        for pitch in (-85_i32..=85).step_by(5) {
            let mut last = view_correction(seen(-180., pitch as f32));
            for yaw in -180_i32..=180 {
                let now = view_correction(seen(yaw as f32, pitch as f32));
                let mirror = view_correction(seen(-yaw as f32, pitch as f32));
                for i in 0..6 {
                    assert!((0. ..=limit[i]).contains(&now[i]), "{yaw} {pitch} {now:?}");
                    assert!((now[i] - mirror[i ^ 1]).abs() < 1e-4, "{yaw} {pitch}");
                    assert!((now[i] - last[i]).abs() < 0.02, "{yaw} {pitch}");
                    assert!(yaw.abs() < 105 || now[i] < 1e-4);
                }
                last = now;
            }
        }
        // Seen from the actor's left, the right side is the far one.
        let left = view_correction(seen(45., 0.));
        assert!(left[1] > 0.06 && left[3] > 0.19 && left[5] > 0.29);
        assert_eq!([left[0], left[2], left[4]], [0.; 3]);
        for bad in [
            Vec3::ZERO,
            Vec3::NAN,
            Vec3::INFINITY,
            Vec3::X * f32::INFINITY,
        ] {
            assert_eq!(view_correction(bad), [0.; 6], "{bad}");
        }
    }

    #[test]
    fn the_view_correction_yields_to_blinks_and_emotions() {
        let settings = view_settings(&VIEW_NAMES);
        let mut face = Performance::seeded(0);
        let mut weights = ExpressionOverrides::default();
        let mut step = |face: &mut Performance, blink_s: f64| {
            face.blink_s = blink_s;
            face.advance(1. / 60., None, &mut weights, Some(&settings), true);
            VIEW_NAMES.map(|name| weights.0.get(name).copied().unwrap_or_default())
        };
        face.eye = Some(seen(45., 0.));
        // A camera cut eases in.
        assert!((0.005..0.02).contains(&step(&mut face, -10.)[1]));
        for _ in 0..90 {
            step(&mut face, -10.);
        }
        let rest = step(&mut face, -10.);
        assert!((rest[1] - VIEW_LID_TURN).abs() < 1e-3 && (rest[5] - VIEW_CHEEK).abs() < 1e-3);
        let shut = step(&mut face, 0.08);
        assert!(shut[1] < 1e-4);
        assert!(shut[5] > 0.29);
        // Happy replaces asymmetric view correction with symmetric AU6 eye-smile.
        face.cycle();
        for _ in 0..90 {
            step(&mut face, -10.);
        }
        let happy = step(&mut face, -10.);
        assert!((happy[0] - happy[1]).abs() < 1e-4 && (happy[0] - AU6_LID_MAX).abs() < 1e-3);
        assert!(happy[2] < 1e-3 && happy[3] < 1e-3);
        assert!((happy[4] - happy[5]).abs() < 1e-4 && (happy[4] - AU6_CHEEK_MAX).abs() < 1e-3);
        // Non-smiling emotions zero out all six view channels.
        for _ in 0..ANGRY {
            face.cycle();
        }
        for _ in 0..90 {
            step(&mut face, -10.);
        }
        assert!(step(&mut face, -10.).iter().all(|weight| *weight < 1e-3));
        face.preview = None;
        face.eye = None;
        for _ in 0..90 {
            step(&mut face, -10.);
        }
        assert!(step(&mut face, -10.).iter().all(|weight| *weight < 1e-3));
    }

    #[test]
    fn the_active_camera_lowers_the_far_lid_of_a_bound_rig() {
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<Messages<Reply>>();
        let actor = world.spawn_empty().id();
        let [rig, ..] = crate::locomotion::test_rig(&mut world, actor);
        let mut face = Performance::seeded(0);
        face.blink_s = -1e6;
        world.entity_mut(rig).insert((
            face,
            ExpressionOverrides::default(),
            view_settings(&VIEW_NAMES[..2]),
        ));
        let head = world
            .get::<crate::locomotion::Skeleton>(rig)
            .unwrap()
            .head();
        let head = world.get::<GlobalTransform>(head).unwrap().translation();
        let mut camera = |at: Vec3, is_active: bool| {
            world
                .spawn((
                    Camera3d::default(),
                    Camera {
                        is_active,
                        ..default()
                    },
                    GlobalTransform::from_translation(at),
                ))
                .id()
        };
        // An inactive camera on the other side does not count.
        camera(head + seen(-45., 0.), false);
        let eye = camera(head + seen(45., 0.), true);
        let lids = |world: &mut World| {
            for _ in 0..90 {
                world
                    .resource_mut::<Time>()
                    .advance_by(std::time::Duration::from_millis(16));
                world.run_system_once(animate).unwrap();
            }
            let weights = &world.get::<ExpressionOverrides>(rig).unwrap().0;
            ["blinkLeft", "blinkRight"].map(|name| weights.get(name).copied().unwrap_or_default())
        };
        let [near, far] = lids(&mut world);
        assert!(near < 1e-3 && (far - VIEW_LID_TURN).abs() < 1e-3);
        let front = GlobalTransform::from_translation(head + seen(0., 0.));
        *world.get_mut::<GlobalTransform>(eye).unwrap() = front;
        assert!(lids(&mut world).iter().all(|lid| *lid < 1e-3));
    }

    #[test]
    fn a_rig_without_the_shapes_gets_none_and_a_moving_camera_allocates_nothing() {
        let run = |settings: Option<&ExpressionSettings>| {
            let mut face = Performance::seeded(0);
            let mut weights = ExpressionOverrides::default();
            for _ in 0..30 {
                face.blink_s = -10.;
                face.eye = Some(seen(45., -30.));
                face.advance(1. / 60., None, &mut weights, settings, true);
            }
            (face, weights)
        };
        let bare = view_settings(&["blink", "happy"]);
        for settings in [None, Some(&bare)] {
            assert!(run(settings).1.0.is_empty());
        }
        // The default player authors the lids only.
        let lids = view_settings(&VIEW_NAMES[..2]);
        let (mut face, mut weights) = run(Some(&lids));
        assert_eq!(weights.0.len(), 2);
        let used = crate::heap::allocs(|| {
            for i in 0..720 {
                face.blink_s = -10.;
                face.eye = Some(seen(i as f32, -20.));
                face.advance(1. / 60., None, &mut weights, Some(&lids), true);
            }
        });
        assert_eq!(used, 0);
        assert_eq!(weights.0.len(), 2);
    }

    #[test]
    fn repeated_saccades_blinks_and_vowels_reuse_override_keys() {
        let settings = view_settings(&VIEW_NAMES);
        let trace = |custom| {
            let mut face = Performance::seeded(37);
            let mut weights = ExpressionOverrides::default();
            let mut frames = [[0; 4]; 720];
            let mut step = |i: usize| {
                face.gaze = Some(seen(if i % 80 < 40 { -35. } else { 35. }, -20.));
                let audio = (i % 60 < 15).then_some(viseme::VoiceFrame::Cued([0.15; 5]));
                face.advance(1. / 60., audio, &mut weights, Some(&settings), custom);
                ["blink", "aa", VIEW_NAMES[0], VIEW_NAMES[1]]
                    .map(|name| weights.0.get(name).copied().unwrap_or_default().to_bits())
            };
            for i in 0..720 {
                step(i);
            }
            let used = crate::heap::allocs(|| {
                for (i, frame) in frames.iter_mut().enumerate() {
                    *frame = step(i);
                }
            });
            assert_eq!(used, 0);
            assert!(frames.iter().any(|frame| frame[0] != 0));
            frames
        };
        for custom in [false, true] {
            assert_eq!(trace(custom), trace(custom));
        }
    }

    #[test]
    fn a_custom_rig_allocates_nothing_from_its_first_blink_and_vowel() {
        let settings = view_settings(&VIEW_NAMES);
        for custom in [true, false] {
            let mut face = Performance::seeded(37);
            let mut weights = override_slots();
            let [mut blinks, mut vowels, mut releases] = [0; 3];
            // No warm-up. Count from frame one over 60 s.
            let used = crate::heap::allocs(|| {
                let mut held = false;
                for i in 0..3600 {
                    face.eye = Some(seen((i % 90) as f32 - 45., -20.));
                    face.gaze = Some(seen(if i % 80 < 40 { -35. } else { 35. }, -20.));
                    face.preview = (i % 400 < 200).then_some(i / 400 % PREVIEWS.len());
                    let audio = (i % 60 < 15).then_some(viseme::VoiceFrame::Cued([0.15; 5]));
                    face.advance(1. / 60., audio, &mut weights, Some(&settings), custom);
                    let on = |name| weights.0.get(name).is_some_and(|weight| *weight > 0.);
                    blinks += usize::from(on(BLINK));
                    vowels += usize::from(on(viseme::NAMES[0]));
                    let keyed = weights.0.contains_key(BLINK);
                    releases += usize::from(held && !keyed);
                    held = keyed;
                }
            });
            assert_eq!(used, 0, "custom: {custom}");
            assert!(blinks > 0 && vowels > 0);
            // Only a custom rig hands its names back between blinks.
            assert_eq!(releases > 5, custom, "{releases} releases");
        }
    }

    #[test]
    fn blink_carries_the_remainder_past_reopening() {
        let mut whole = Performance::seeded(7);
        let mut split = Performance::seeded(7);
        whole.blink_s = 0.220;
        split.blink_s = 0.220;
        whole.blink(0.040);
        split.blink(0.020);
        split.blink(0.020);
        assert!((whole.blink_s - split.blink_s).abs() < 1e-6);
        assert_eq!(whole.seed, split.seed);
    }

    #[test]
    fn scheduled_blinks_keep_phase_across_frame_rates_and_spikes() {
        let trace = |hz: u32, spike: bool| {
            let mut face = Performance::seeded(7);
            face.blink_s = 0.220;
            let dt_s = 1. / hz as f32;
            // Cross multiple cycles, then sample the next ten seconds at 30 Hz.
            if spike {
                face.blink(10.);
            } else {
                for _ in 0..10 * hz {
                    face.blink(dt_s);
                }
            }
            let mut samples = [0.; 300];
            for sample in &mut samples {
                for _ in 0..hz / 30 {
                    *sample = face.blink(dt_s);
                }
            }
            samples
        };
        let baseline = trace(30, false);
        assert!(baseline.iter().any(|&weight| weight > 0.9));
        for (hz, spike) in [(60, false), (120, false), (60, true)] {
            for (i, (a, b)) in baseline.iter().zip(trace(hz, spike)).enumerate() {
                assert!(
                    (a - b).abs() < 0.0001,
                    "{hz} Hz, spike={spike}, sample {i}: {a} vs {b}"
                );
            }
        }
    }

    #[test]
    fn staggered_blinks_close_hold_and_reopen() {
        let mut face = Performance::seeded(0);
        let first = face.blink_s;
        face.blink_s = 0.;
        assert_eq!(face.blink(0.), 0.);
        assert!((face.blink(0.037) - 0.5).abs() < 0.001);
        assert_eq!(face.blink(0.05), 1.);
        assert!((0.2..0.8).contains(&face.blink(0.08)));
        assert_eq!(face.blink(0.08), 0.);
        assert_ne!(face.blink_s, first);
        assert!((-5.8..=-2.1).contains(&face.blink_s));
    }

    #[test]
    fn downward_gaze_couples_into_bilateral_upper_eyelid_follow() {
        assert_eq!(gaze_lid_follow(seen(0., 0.)), 0.);
        assert_eq!(gaze_lid_follow(seen(0., 10.)), 0.);
        assert!((gaze_lid_follow(seen(0., -6.)) - 0.12).abs() < 1e-5);
        assert!((gaze_lid_follow(seen(0., -12.)) - GAZE_LID_FOLLOW_RATIO).abs() < 1e-5);
        assert!((gaze_lid_follow(seen(0., -35.)) - GAZE_LID_FOLLOW_RATIO).abs() < 1e-5);
        assert!((gaze_lid_follow(work_down_gaze()) - GAZE_LID_FOLLOW_RATIO).abs() < 1e-5);
        for bad in [Vec3::ZERO, Vec3::NAN, Vec3::INFINITY, seen(180., -12.)] {
            assert_eq!(gaze_lid_follow(bad), 0., "{bad}");
        }

        let settings = view_settings(&VIEW_NAMES[..2]);
        let mut face = Performance::seeded(0);
        let mut weights = ExpressionOverrides::default();
        face.eye = Some(seen(0., 0.));
        face.gaze = Some(work_down_gaze());
        for _ in 0..45 {
            face.blink_s = -10.;
            face.advance(1. / 60., None, &mut weights, Some(&settings), true);
        }
        let left = weights.0["blinkLeft"];
        let right = weights.0["blinkRight"];
        assert!((left - GAZE_LID_FOLLOW_RATIO).abs() < 1e-3, "{left}");
        assert!((left - right).abs() < 1e-6, "{left} {right}");

        // Active blink takes precedence so lids never over-close.
        face.blink_s = 0.;
        face.advance(0.08, None, &mut weights, Some(&settings), true);
        assert_eq!(weights.0["blink"], 1.);
        assert!(weights.0["blinkLeft"] < 1e-4 && weights.0["blinkRight"] < 1e-4);
    }

    #[test]
    fn saccadic_blink_triggers_deterministically_above_22_deg_with_cooldown() {
        assert_eq!(saccade_blink_probability(0.), 0.);
        assert_eq!(saccade_blink_probability(22.), 0.);
        assert!(saccade_blink_probability(22.5) >= SACCADE_BLINK_MIN_PROB);
        assert!(saccade_blink_probability(80.) <= SACCADE_BLINK_MAX_PROB);

        // Sub-threshold gaze jumps (<= 22 deg) never trigger saccadic blinks.
        let mut calm = Performance::seeded(0);
        calm.blink_s = -10.;
        calm.gaze = Some(seen(0., 0.));
        let mut weights = ExpressionOverrides::default();
        calm.advance(1. / 60., None, &mut weights, None, true);
        calm.gaze = Some(seen(20., 0.));
        calm.advance(1. / 60., None, &mut weights, None, true);
        assert!(calm.blink_s < -9., "20 deg shift must not trigger blink");

        // Large (> 22 deg) saccade triggers deterministically from the LCG seed,
        // and the refractory cooldown prevents strobing on rapid follow-up jumps.
        let run_trace = |seed: u32| {
            let mut face = Performance::seeded(0);
            face.saccade_seed = seed;
            face.blink_s = -10.;
            let mut out = Vec::new();
            let mut w = ExpressionOverrides::default();
            face.gaze = Some(seen(-35., 0.));
            face.advance(1. / 60., None, &mut w, None, true);
            for step in 0..10 {
                let yaw = if step % 2 == 0 { 35. } else { -35. };
                face.gaze = Some(seen(yaw, 0.));
                let triggered =
                    face.check_saccade_blink(face.gaze.and_then(|v| v.try_normalize()), 1. / 60.);
                out.push(triggered);
                // Keep blink_s negative to prove cooldown—not active blink—blocks strobes.
                face.blink_s = -10.;
            }
            out
        };
        // Find a deterministic seed that triggers on the first 70-deg jump.
        let seed = (0_u32..64).find(|&s| run_trace(s)[0]).unwrap();
        let trace = run_trace(seed);
        assert_eq!(
            trace,
            run_trace(seed),
            "LCG saccadic blink must be deterministic"
        );
        assert!(trace[0], "first >22 deg saccade should trigger");
        assert!(
            trace[1..].iter().all(|&t| !t),
            "cooldown must prevent strobing during rapid jumps: {trace:?}"
        );

        // Once the cooldown expires, a fresh >22 deg jump can trigger again.
        let mut face = Performance::seeded(0);
        face.saccade_seed = seed;
        face.blink_s = -10.;
        assert!(!face.check_saccade_blink(Some(seen(-35., 0.).normalize()), 1. / 60.));
        assert!(face.check_saccade_blink(Some(seen(35., 0.).normalize()), 1. / 60.));
        face.blink_s = -10.;
        assert!(!face.check_saccade_blink(Some(seen(-35., 0.).normalize()), 0.1));
        assert!(face.saccade_cooldown_s > 0.);
        // Advance past cooldown without jumping, then jump again with a known triggering seed.
        assert!(
            !face.check_saccade_blink(Some(seen(-35., 0.).normalize()), SACCADE_BLINK_COOLDOWN_S)
        );
        assert_eq!(face.saccade_cooldown_s, 0.);
        face.saccade_seed = seed;
        assert!(face.check_saccade_blink(Some(seen(35., 0.).normalize()), 1. / 60.));
    }

    #[test]
    fn missing_gaze_defers_the_first_saccadic_blink() {
        let [z, x] = [Some(Vec3::Z), Some(Vec3::X)];
        let u = Performance::seeded(0).saccade_seed;
        let v = u.wrapping_mul(1664525).wrapping_add(1013904223);
        for (directions, triggers, cooldowns_s, seeds) in [
            (
                [z, z, x, z],
                [false, false, true, false],
                [0.0_f32, 0.0, 0.65, 0.525],
                [u, u, v, v],
            ),
            (
                [z, None, x, z],
                [false, false, false, true],
                [0.0, 0.0, 0.0, 0.65],
                [u, u, u, v],
            ),
        ] {
            let mut face = Performance::seeded(0);
            for (i, direction) in directions.into_iter().enumerate() {
                let triggered = face.check_saccade_blink(direction, 0.125);
                assert_eq!(triggered, triggers[i], "{directions:?} call {i}");
                assert_eq!(face.prev_gaze_dir, direction, "{directions:?} call {i}");
                assert!(
                    (face.saccade_cooldown_s - cooldowns_s[i]).abs() <= 1e-6,
                    "{directions:?} call {i}: {}",
                    face.saccade_cooldown_s
                );
                assert_eq!(face.saccade_seed, seeds[i], "{directions:?} call {i}");
            }
        }
    }

    #[test]
    fn rejected_gaze_jumps_leave_the_idle_blink_schedule_alone() {
        // Ten idle seconds at 60 Hz while the gaze flips 70 degrees every
        // `period` frames. Counts the lost rolls.
        let trace = |seed: u32, period: usize| {
            let mut face = Performance::seeded(seed);
            let mut lost = 0;
            let mut accepted = 0;
            let blinks: Vec<u32> = (0..600)
                .map(|i| {
                    let yaw = if (i / period).is_multiple_of(2) {
                        -35.
                    } else {
                        35.
                    };
                    let gaze = seen(yaw, 0.).try_normalize();
                    let before = face.saccade_seed;
                    let triggered = face.check_saccade_blink(gaze, 1. / 60.);
                    accepted += usize::from(triggered);
                    lost += usize::from(!triggered && before != face.saccade_seed);
                    face.blink(1. / 60.).to_bits()
                })
                .collect();
            (blinks, lost, accepted)
        };
        let mut checked = 0;
        // Neighboring seeds draw nearly the same first roll, so spread them out.
        for seed in (0..256_u32).map(|i| i.wrapping_mul(0x9e37_79b9)) {
            let (still, ..) = trace(seed, usize::MAX);
            let (jumping, lost, accepted) = trace(seed, 300);
            if accepted == 0 && lost > 0 {
                assert_eq!(jumping, still, "seed {seed}");
                checked += 1;
            } else if accepted > 0 {
                // A genuine saccade still blinks.
                assert_ne!(jumping, still, "seed {seed}");
            }
        }
        assert!(checked > 0, "no run lost every roll");
    }

    #[test]
    fn happy_arbitration_blends_bounded_bilateral_au6_without_overclosing_eyes() {
        let settings = view_settings(&VIEW_NAMES);
        let neutral = REST.arbitrate_with_au6(Some(&settings));
        assert_eq!((neutral.au6_cheek, neutral.au6_lid), (0., 0.));

        let full_happy = feeling([(HAPPY, 1.)]).arbitrate_with_au6(Some(&settings));
        assert!((full_happy.au6_cheek - AU6_CHEEK_MAX).abs() < 1e-6);
        assert!((full_happy.au6_lid - AU6_LID_MAX).abs() < 1e-6);

        // Extreme / non-finite / concurrent blink inputs stay safely bounded.
        for blink in [0., 0.3, 0.7, 1.] {
            for happy in [-1., 0., 0.5, 1., 5., f32::NAN, f32::INFINITY] {
                let asked = Face {
                    blink,
                    ..feeling([(HAPPY, happy)])
                };
                let arb = asked.arbitrate_with_au6(Some(&settings));
                assert!((0. ..=AU6_CHEEK_MAX).contains(&arb.au6_cheek));
                assert!((0. ..=AU6_LID_MAX).contains(&arb.au6_lid));
                assert!(arb.face.blink + arb.au6_lid <= 1. + 1e-5, "{arb:?}");
            }
        }

        // Combined downward gaze follow + view turn + happy AU6 stays under MAX_PASSIVE_LID.
        let mut face = Performance::seeded(0);
        let mut weights = ExpressionOverrides::default();
        face.eye = Some(seen(45., -30.));
        face.gaze = Some(work_down_gaze());
        face.cycle(); // happy
        for _ in 0..90 {
            face.blink_s = -10.;
            face.advance(1. / 60., None, &mut weights, Some(&settings), true);
        }
        for lid in ["blinkLeft", "blinkRight"] {
            let v = weights.0[lid];
            assert!(
                (AU6_LID_MAX..=MAX_PASSIVE_LID + 1e-5).contains(&v),
                "{lid}={v}"
            );
        }
        assert!((weights.0["viewCheekLeft"] - weights.0["viewCheekRight"]).abs() < 1e-4);
        assert!((weights.0["viewCheekLeft"] - AU6_CHEEK_MAX).abs() < 1e-3);
    }

    #[test]
    fn surprised_suppresses_downward_gaze_eyelid_follow() {
        // Unrestricted overrideBlink on `surprised` must still suppress
        // downward gaze upper-eyelid follow so surprised eyes stay wide open.
        let mut settings = view_settings(&VIEW_NAMES[..2]);
        settings.0.insert(
            "surprised".into(),
            setting("Other", false, [ExpressionOverrideType::None; 2]),
        );
        let mut face = Performance::seeded(0);
        let mut weights = ExpressionOverrides::default();
        face.eye = Some(seen(0., 0.));
        face.gaze = Some(work_down_gaze());
        // Establish full downward gaze lid-follow while neutral.
        for _ in 0..45 {
            face.blink_s = -10.;
            face.advance(1. / 60., None, &mut weights, Some(&settings), true);
        }
        assert!((weights.0["blinkLeft"] - GAZE_LID_FOLLOW_RATIO).abs() < 1e-3);
        assert!((weights.0["blinkRight"] - GAZE_LID_FOLLOW_RATIO).abs() < 1e-3);

        // Engage full `surprised` (PREVIEWS[SURPRISED]) while still looking down.
        face.preview = Some(SURPRISED);
        face.previews[SURPRISED] = 1.;
        face.blink_s = -10.;
        face.advance(1. / 60., None, &mut weights, Some(&settings), true);
        assert_eq!(weights.0["surprised"], 1.);
        assert!(
            weights.0["blinkLeft"] < 1e-5 && weights.0["blinkRight"] < 1e-5,
            "surprised=1.0 must suppress downward gaze lids: {:?}",
            [weights.0["blinkLeft"], weights.0["blinkRight"]]
        );

        // Releasing `surprised` restores downward gaze lid follow.
        face.preview = None;
        face.previews[SURPRISED] = 0.;
        face.blink_s = -10.;
        face.advance(1. / 60., None, &mut weights, Some(&settings), true);
        assert!((weights.0["blinkLeft"] - GAZE_LID_FOLLOW_RATIO).abs() < 1e-3);
        assert!((weights.0["blinkRight"] - GAZE_LID_FOLLOW_RATIO).abs() < 1e-3);
    }

    #[test]
    fn view_corrections_release_authored_gestures_on_a_custom_rig() {
        let settings = view_settings(&VIEW_NAMES);
        for (i, name) in VIEW_NAMES.into_iter().enumerate() {
            let (mut world, root) = authored_rig("", [ExpressionOverrideType::None; 2], false);
            let mut authored = VrmExpressionWeights::default();
            authored.0.insert(name.into(), 1.);
            let mut rig = world.entity_mut(root);
            rig.insert((view_settings(&VIEW_NAMES), authored));
            rig.get_mut::<ExpressionOverrides>()
                .unwrap()
                .0
                .insert("custom".into(), 0.25);
            // Even channels are the actor's left, far when seen from the right.
            let side = if i % 2 == 0 { -45. } else { 45. };
            let mut run = |eye: Option<Vec3>, preview: Option<usize>| {
                let (mut face, mut weights) = world
                    .query::<(&mut Performance, &mut ExpressionOverrides)>()
                    .get_mut(&mut world, root)
                    .unwrap();
                face.eye = eye;
                face.preview = preview;
                for _ in 0..90 {
                    face.blink_s = -10.;
                    face.advance(1. / 60., None, &mut weights, Some(&settings), true);
                }
                let written = weights.0.get(name).copied();
                assert_eq!(weights.0["custom"], 0.25, "{name}");
                world.run_system_once(apply_expression_morph_binds).unwrap();
                let shown = world.get::<EffectiveExpressionWeights>(root).unwrap().0[name];
                (written, shown)
            };
            let (written, shown) = run(Some(seen(side, 0.)), None);
            let active = written.unwrap_or_default();
            assert!(
                active > 0.05 && shown == active,
                "{name} active {written:?}"
            );
            let suppressed = run(Some(seen(side, 0.)), Some(ANGRY));
            // The emotion eases in, so the weight nears zero but stays held.
            assert!(
                suppressed.0.is_some_and(|held| held < 0.001) && suppressed.1 < 0.001,
                "{name} suppressed {suppressed:?}"
            );
            assert_eq!(run(None, None), (None, 1.), "{name} released");
            // The emotion is already up when the camera turns back.
            assert_eq!(run(None, Some(ANGRY)), (None, 1.), "{name} idle");
            let reacquired = run(Some(seen(side, 0.)), Some(ANGRY));
            assert!(
                reacquired.0.is_some_and(|held| held < 0.001) && reacquired.1 < 0.001,
                "{name} reacquired {reacquired:?}"
            );
        }
    }

    #[test]
    fn released_corrections_invent_nothing_keep_foreign_keys_and_allocate_nothing() {
        let lids = view_settings(&VIEW_NAMES[..2]);
        let all = view_settings(&VIEW_NAMES);
        for (settings, expected) in [(&lids, [3; 2]), (&all, [5; 2])] {
            let mut face = Performance::seeded(0);
            let mut weights = ExpressionOverrides::default();
            weights.0.insert("custom".into(), 0.25);
            let mut cycle = || {
                let mut held = [0; 2];
                for (yaw, count) in [-45., 45.].into_iter().zip(&mut held) {
                    face.blink_s = -10.;
                    face.eye = Some(seen(yaw, -30.));
                    face.advance(1., None, &mut weights, Some(settings), true);
                    *count = weights.0.len();
                }
                face.blink_s = -10.;
                face.eye = None;
                face.advance(1., None, &mut weights, Some(settings), true);
                assert_eq!(weights.0.len(), 1);
                assert_eq!(weights.0["custom"], 0.25);
                held
            };
            // Both lids from under the chin, and only the far brow and cheek.

            assert_eq!(cycle(), expected);
            let used = crate::heap::allocs(|| {
                for _ in 0..1_000 {
                    assert_eq!(cycle(), expected);
                }
            });
            assert_eq!(used, 0);

            // Released, then asked again under an emotion that suppresses it.
            let mut suppressed = || {
                face.blink_s = -10.;
                face.preview = Some(ANGRY);
                face.eye = None;
                face.advance(1., None, &mut weights, Some(settings), true);
                assert!(VIEW_NAMES.iter().all(|name| !weights.0.contains_key(*name)));
                face.blink_s = -10.;
                face.eye = Some(seen(-45., 0.));
                face.advance(1., None, &mut weights, Some(settings), true);
                let mut held = 0;
                for name in VIEW_NAMES {
                    if let Some(value) = weights.0.get(name) {
                        assert!(*value < 0.001, "{name} {value}");
                        held += 1;
                    }
                }
                face.blink_s = -10.;
                face.preview = None;
                face.eye = None;
                // Long enough for the emotion to ease out.
                face.advance(10., None, &mut weights, Some(settings), true);
                assert_eq!(weights.0.len(), 1);
                held
            };
            let held = suppressed();
            // The far lid, plus the far brow and cheek where the rig has them.
            assert_eq!(held, if settings.0.len() == 2 { 1 } else { 3 });
            let used = crate::heap::allocs(|| {
                for _ in 0..1_000 {
                    assert_eq!(suppressed(), held);
                }
            });
            assert_eq!(used, 0);
        }

        // A correction someone else wrote is not this performance's to remove.
        let mut face = Performance::seeded(0);
        let mut weights = ExpressionOverrides::default();
        weights.0.insert("viewBrowLeft".into(), 0.5);
        face.advance(1., None, &mut weights, Some(&all), true);
        assert_eq!(weights.0["viewBrowLeft"], 0.5);
    }
}
