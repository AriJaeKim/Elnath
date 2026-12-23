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

    fn advance(
        &mut self,
        dt_s: f32,
        audio: Option<viseme::VoiceFrame>,
        weights: &mut ExpressionOverrides,
        custom: bool,
    ) {
        if !self.line.is_empty() {
            let target = viseme::syllable(&self.line, self.speech_s + dt_s * 0.5);
            viseme::damp(&mut self.mouth, target, dt_s);
        } else if let Some(viseme::VoiceFrame::Cued(pose)) = audio {
            // The sidecar already has a seekable envelope. Damping it again
            // would make the rendered pose depend on previous frame times.
            self.mouth = pose;
        } else {
            let target = audio.map(viseme::VoiceFrame::weights).unwrap_or_default();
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
        let mut set = |name: &str, value: f32| {
            // A zero override masks a VRMA track. Release idle channels after
            // a blink or voice clip without touching unrelated expressions.
            // Only a preview writes the last three, so every rig drops them.
            let release = custom || PREVIEWS[2..].contains(&name);
            if release && value < 0.001 && !(audio.is_some() && viseme::NAMES.contains(&name)) {
                weights.0.remove(name);
            } else if let Some(slot) = weights.0.get_mut(name) {
                *slot = value;
            } else {
                weights.0.insert(name.to_owned(), value);
            }
        };
        for (name, value) in viseme::NAMES.into_iter().zip(self.mouth) {
            set(name, value);
        }
        set("blink", self.blink(dt_s));
        let mood = if self.happy {
            [self.mood, self.calm]
        } else {
            [0., self.mood.max(self.calm)]
        };
        for (i, name) in PREVIEWS.into_iter().enumerate() {
            let mood = mood.get(i).copied().unwrap_or_default();
            set(name, self.previews[i].max(mood));
        }
    }
}

pub fn register(app: &mut App) {
    app.add_message::<Reply>()
        .add_systems(PreUpdate, preview.after(bevy::input::InputSystems))
        .add_systems(Update, animate);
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
    Has<crate::silk::CustomAvatar>,
    Option<(&'static AudioPlayer<Voice>, &'static AudioSink)>,
);

fn animate(
    time: Res<Time>,
    residents: Query<&Resident>,
    mut cues: MessageReader<Reply>,
    mut roots: Query<FaceRig>,
    voices: Option<Res<Assets<Voice>>>,
) {
    for cue in cues.read() {
        for (actor, mut face, _, _, _) in &mut roots {
            if residents
                .get(actor.parent())
                .is_ok_and(|r| r.slot == cue.slot)
            {
                face.say(&cue.line, cue.happy);
            }
        }
    }
    for (_, mut face, mut weights, custom, playing) in &mut roots {
        let audio = playing
            .and_then(|(clip, sink)| Some(voices.as_ref()?.get(&clip.0)?.at(sink.position())));
        if let Some(frame) = audio
            && frame.weights().iter().sum::<f32>() > 0.1
        {
            info_once!("PCM playhead produced active VRM vowel weights");
        }
        face.advance(time.delta_secs(), audio, &mut weights, custom);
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
            face.advance(dt, Some(viseme::VoiceFrame::Cued(pose)), &mut weights, true);
            assert_eq!(viseme::NAMES.map(|name| weights.0[name]), pose);
        }
        face.advance(
            0.01,
            Some(viseme::VoiceFrame::Cued([0.; 5])),
            &mut weights,
            true,
        );
        assert_eq!(viseme::NAMES.map(|name| weights.0[name]), [0.; 5]);
        face.advance(0.01, None, &mut weights, true);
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
            face.advance(0.1, None, &mut weights, false);
        }
        assert!(weights.0["aa"] > 0.8);
        for _ in 0..30 {
            face.advance(0.1, None, &mut weights, false);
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
            true,
        );
        assert_eq!(weights.0["blink"], 1.);
        assert!(weights.0["aa"] > 0.8);
        assert_eq!(weights.0["oh"], 0.);
        for _ in 0..8 {
            face.advance(0.1, None, &mut weights, true);
        }
        assert_eq!(weights.0.len(), 1);
        assert_eq!(weights.0["custom"], 0.);
    }

    #[test]
    fn preview_cycles_one_expression_at_a_time_and_releases_a_custom_rig() {
        let mut face = Performance::new(Entity::PLACEHOLDER);
        let mut weights = ExpressionOverrides::default();
        weights.0.insert("custom".into(), 0.);
        for name in PREVIEWS {
            let before = weights.0.clone();
            assert_eq!(face.cycle(), name);
            // The first frame blends, so a press never pops the face.
            face.blink_s = -10.;
            face.advance(1. / 60., None, &mut weights, true);
            assert!((0.05..0.2).contains(&weights.0[name]));
            for (old, value) in before.iter().filter(|(_, v)| **v > 0.5) {
                assert!((0.8..*value).contains(&weights.0[old]), "{old}");
            }
            for _ in 0..90 {
                face.advance(1. / 60., None, &mut weights, true);
                assert!(weights.0.values().all(|v| (0. ..=1.).contains(v)));
            }
            assert!(weights.0[name] > 0.99);
            // The previous preview is gone, not held at zero.
            assert_eq!(weights.0.len(), 2, "{:?}", weights.0);

            // Blinks and speech are still requested on top of the held face.
            // The VRM's own overrides may suppress them later.
            face.blink_s = 0.;
            let voice = viseme::VoiceFrame::Cued([0.7, 0., 0., 0., 0.]);
            face.advance(0.08, Some(voice), &mut weights, true);
            assert_eq!((weights.0["blink"], weights.0["aa"]), (1., 0.7));
            assert!(weights.0[name] > 0.99);
            face.blink_s = -10.;
            for _ in 0..90 {
                face.advance(1. / 60., None, &mut weights, true);
            }
            assert_eq!(weights.0.len(), 2, "{:?}", weights.0);
        }
        assert_eq!(face.cycle(), "neutral");
        for _ in 0..90 {
            face.advance(1. / 60., None, &mut weights, true);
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
    /// pass from bevy_vrm1. Returns the effective `name`, blink and "aa".
    fn blink_and_speak(world: &mut World, root: Entity, name: &str) -> [f32; 3] {
        let (mut face, mut weights) = world
            .query::<(&mut Performance, &mut ExpressionOverrides)>()
            .get_mut(world, root)
            .unwrap();
        face.blink_s = 0.;
        let voice = viseme::VoiceFrame::Cued([0.7, 0., 0., 0., 0.]);
        face.advance(0.08, Some(voice), &mut weights, true);
        // The driver asks for both in full. Only the pass can suppress them.
        assert_eq!((weights.0["blink"], weights.0["aa"]), (1., 0.7));
        world.run_system_once(apply_expression_morph_binds).unwrap();
        let effective = &world.get::<EffectiveExpressionWeights>(root).unwrap().0;
        [name, "blink", "aa"].map(|name| effective[name])
    }

    fn settle(world: &mut World, root: Entity) {
        let (mut face, mut weights) = world
            .query::<(&mut Performance, &mut ExpressionOverrides)>()
            .get_mut(world, root)
            .unwrap();
        for _ in 0..90 {
            face.advance(1. / 60., None, &mut weights, true);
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
                    assert_eq!(blink_and_speak(&mut world, root, name), [0., 1., 0.7]);
                    for _ in 0..=i {
                        press_f6(&mut world);
                    }

                    // Easing in: block already suppresses, blend is partial.
                    let [weight, closed, open] = blink_and_speak(&mut world, root, name);
                    assert!((0.3..0.5).contains(&weight), "{case}: {weight}");
                    assert!((closed - passes(blink, weight)).abs() < 1e-5, "{case}");
                    assert!((open - 0.7 * passes(mouth, weight)).abs() < 1e-5, "{case}");

                    // Held: blend suppresses almost as much as block.
                    settle(&mut world, root);
                    let [weight, closed, open] = blink_and_speak(&mut world, root, name);
                    assert!(weight > 0.99, "{case}: {weight}");
                    let kept = |mode| if mode == None { 1. } else { 0. };
                    assert!((closed - kept(blink)).abs() < 0.01, "{case}: {closed}");
                    assert!((open - 0.7 * kept(mouth)).abs() < 0.01, "{case}: {open}");

                    // Leaving the preview gives both channels back.
                    press_f6(&mut world);
                    settle(&mut world, root);
                    assert_eq!(
                        blink_and_speak(&mut world, root, name),
                        [0., 1., 0.7],
                        "{case}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_partly_blended_preview_drops_a_binary_blink() {
        use ExpressionOverrideType::{Blend, None};
        let (mut world, root) = authored_rig("happy", [Blend, None], true);
        assert_eq!(blink_and_speak(&mut world, root, "happy"), [0., 1., 0.7]);
        press_f6(&mut world);
        let [weight, closed, open] = blink_and_speak(&mut world, root, "happy");
        assert!((0.3..0.5).contains(&weight));
        assert_eq!((closed, open), (0., 0.7));
    }

    #[test]
    fn a_reply_does_not_weaken_a_preview_and_bundled_rigs_drop_unused_channels() {
        let mut face = Performance::new(Entity::PLACEHOLDER);
        let mut weights = ExpressionOverrides::default();
        face.cycle();
        for _ in 0..90 {
            face.advance(1. / 60., None, &mut weights, false);
        }
        face.say("Aaaaaaaaaaaaaaaaaaaa", true);
        for _ in 0..30 {
            face.advance(1. / 60., None, &mut weights, false);
            assert!(weights.0["happy"] > 0.99);
        }
        for name in &PREVIEWS[2..] {
            assert!(!weights.0.contains_key(*name));
        }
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
