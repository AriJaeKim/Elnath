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
        let mut set = |name: &str, value: f32| {
            // A zero override masks a VRMA track. Release idle channels after
            // a blink or voice clip without touching unrelated expressions.
            if custom && value < 0.001 && !(audio.is_some() && viseme::NAMES.contains(&name)) {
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
        set("happy", if self.happy { self.mood } else { 0. });
        set("relaxed", if self.happy { 0. } else { self.mood });
    }
}

pub fn register(app: &mut App) {
    app.add_message::<Reply>().add_systems(Update, animate);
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
