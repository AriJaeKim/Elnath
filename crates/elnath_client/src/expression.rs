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
    blink_s: f32,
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
    view: [f32; VIEW_NAMES.len()],
}

impl Performance {
    pub fn new(root: Entity) -> Self {
        let mut face = Self {
            seed: (root.to_bits() as u32).wrapping_mul(0x9e3779b9),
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
            view: default(),
        };
        face.schedule_blink();
        face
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

    fn schedule_blink(&mut self) {
        self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
        self.blink_s = -2.1 - 3.7 * (self.seed as f32 / u32::MAX as f32);
    }

    fn blink(&mut self, dt_s: f32) -> f32 {
        self.blink_s += dt_s;
        let ease = |t: f32| {
            let t = t.clamp(0., 1.);
            t * t * (3. - 2. * t)
        };
        let closed = ease(self.blink_s / 0.074) * (1. - ease((self.blink_s - 0.096) / 0.136));
        if self.blink_s >= 0.232 {
            self.schedule_blink();
        }
        closed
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
        let asked = Face {
            emotions,
            blink: self.blink(dt_s),
            vowels: self.mouth,
        };
        let face = asked.arbitrate(settings);
        let mut set = |name: &str, asked: f32, value: f32| {
            // A zero override masks a VRMA track. Release idle channels after
            // a blink or voice clip without touching unrelated expressions.
            // A channel that only yields to another one stays overridden.
            // Only a preview writes the last three, so every rig drops them.
            let release = custom || PREVIEWS[2..].contains(&name);
            if release && asked < 0.001 && !(audio.is_some() && viseme::NAMES.contains(&name)) {
                weights.0.remove(name);
            } else if let Some(slot) = weights.0.get_mut(name) {
                *slot = value;
            } else {
                weights.0.insert(name.to_owned(), value);
            }
        };
        for (i, name) in viseme::NAMES.into_iter().enumerate() {
            set(name, asked.vowels[i], face.vowels[i]);
        }
        set("blink", asked.blink, face.blink);
        for (i, name) in PREVIEWS.into_iter().enumerate() {
            set(name, asked.emotions[i], face.emotions[i]);
        }
        self.correct_view(dt_s, &face, weights, settings);
    }

    /// Lays the view correction under blinks and emotions, which move the same
    /// lids, brows and cheeks and always win. A name stays in the map once it is
    /// written, so a moving camera does not allocate.
    fn correct_view(
        &mut self,
        dt_s: f32,
        face: &Face,
        weights: &mut ExpressionOverrides,
        settings: Option<&ExpressionSettings>,
    ) {
        let goal = self.eye.map_or(default(), view_correction);
        let ease = 1. - (-dt_s / VIEW_EASE_S).exp();
        let calm = 1. - face.emotions.iter().sum::<f32>().min(1.);
        let Some(settings) = settings else {
            return;
        };
        for (i, name) in VIEW_NAMES.into_iter().enumerate() {
            self.view[i] += (goal[i] - self.view[i]) * ease;
            let lid = if i < 2 { 1. - face.blink } else { 1. };
            let value = unit(self.view[i] * calm * lid);
            if let Some(slot) = weights.0.get_mut(name) {
                *slot = value;
            } else if value > 0.001 && settings.0.contains_key(name) {
                weights.0.insert(name.to_owned(), value);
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
    Option<&'static crate::locomotion::Skeleton>,
    Option<(&'static AudioPlayer<Voice>, &'static AudioSink)>,
);

fn animate(
    time: Res<Time>,
    residents: Query<&Resident>,
    mut cues: MessageReader<Reply>,
    mut roots: Query<FaceRig>,
    voices: Option<Res<Assets<Voice>>>,
    cameras: Query<(&Camera, &GlobalTransform), With<Camera3d>>,
    globals: Query<&GlobalTransform>,
) {
    // Both transforms are from the last frame, which the easing hides.
    let eye = cameras
        .iter()
        .find(|(camera, _)| camera.is_active)
        .map(|(_, at)| at.translation());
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
    for (_, mut face, mut weights, settings, custom, skeleton, playing) in &mut roots {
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
        face.advance(time.delta_secs(), audio, &mut weights, settings, custom);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn cued_vowels_ignore_frame_history_and_release() {
        let mut face = Performance::new(Entity::PLACEHOLDER);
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
        let mut face = Performance::new(Entity::PLACEHOLDER);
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
        let mut face = Performance::new(Entity::PLACEHOLDER);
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
        let mut face = Performance::new(Entity::PLACEHOLDER);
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
                Performance::new(Entity::PLACEHOLDER),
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
                let mut face = Performance::new(Entity::PLACEHOLDER);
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
        let mut face = Performance::new(Entity::PLACEHOLDER);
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
        let mut face = Performance::new(Entity::PLACEHOLDER);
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
        let mut face = Performance::new(Entity::PLACEHOLDER);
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

    fn view_settings(names: &[&str]) -> ExpressionSettings {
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
        let mut face = Performance::new(Entity::PLACEHOLDER);
        let mut weights = ExpressionOverrides::default();
        let mut step = |face: &mut Performance, blink_s: f32| {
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
        face.cycle();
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
        let mut face = Performance::new(rig);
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
            let mut face = Performance::new(Entity::PLACEHOLDER);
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
    fn staggered_blinks_close_hold_and_reopen() {
        let mut face = Performance::new(Entity::PLACEHOLDER);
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
}
