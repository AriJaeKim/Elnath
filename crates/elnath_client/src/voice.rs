//! Optional local audition. Drive the player's face from the audio playhead.
use crate::viseme::{self, CueTrack, FRAME, RATE_HZ, VoiceFrame};
use bevy::{
    audio::{ChannelCount, SampleRate, Source},
    prelude::*,
};
use std::{
    io::{self, Read},
    path::Path,
    sync::Arc,
    time::Duration,
};

const MAX_CUE_DRIFT: Duration = Duration::from_millis(50);
const VOICE_SAMPLE_RATE: SampleRate = match SampleRate::new(RATE_HZ as u32) {
    Some(rate) => rate,
    None => unreachable!(),
};
const STEREO: ChannelCount = match ChannelCount::new(2) {
    Some(channels) => channels,
    None => unreachable!(),
};

#[derive(Asset, TypePath, Clone)]
pub struct Voice {
    samples: Arc<[f32]>,
    cues: Option<Arc<CueTrack>>,
    sample_rate: SampleRate,
    /// Left and right gain of a placed clip. Without them it plays as mono.
    ears: Option<[f32; 2]>,
    index: usize,
}

impl Voice {
    /// The same PCM in stereo, each ear at its own gain. Shares the samples.
    pub(crate) fn placed(&self, ears: [f32; 2]) -> Self {
        Self {
            ears: Some(ears),
            ..self.clone()
        }
    }

    pub(crate) fn pcm(samples: Vec<f32>, sample_rate_hz: u32) -> Self {
        Self {
            samples: samples.into(),
            cues: None,
            sample_rate: SampleRate::new(sample_rate_hz).unwrap_or(VOICE_SAMPLE_RATE),
            ears: None,
            index: 0,
        }
    }

    fn read(input: impl Read) -> io::Result<Self> {
        const MAX_BYTES: usize = RATE_HZ * 2 * 60;
        let mut bytes = Vec::new();
        input.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        if !(2 * FRAME..=MAX_BYTES).contains(&bytes.len()) || !bytes.len().is_multiple_of(2) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected 25 ms to 60 s of mono 16 kHz signed 16-bit little-endian PCM",
            ));
        }
        let samples = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.)
            .collect();
        Ok(Self {
            samples,
            cues: None,
            sample_rate: VOICE_SAMPLE_RATE,
            ears: None,
            index: 0,
        })
    }

    fn clip_duration(&self) -> Duration {
        Duration::from_secs_f64(self.samples.len() as f64 / f64::from(self.sample_rate.get()))
    }

    pub fn at(&self, position: Duration) -> VoiceFrame {
        let time_s = position.as_secs_f64();
        let cursor = (time_s * RATE_HZ as f64) as usize;
        if cursor >= self.samples.len() {
            return VoiceFrame::Spectrum([0.; 5]);
        }
        if let Some(track) = &self.cues
            && track.has_remaining(time_s)
        {
            return VoiceFrame::Cued(track.at(time_s));
        }
        let start = cursor
            .saturating_sub(FRAME / 2)
            .min(self.samples.len() - FRAME);
        VoiceFrame::Spectrum(viseme::spectrum(&self.samples[start..start + FRAME]))
    }
}

impl Decodable for Voice {
    type Decoder = Self;
    fn decoder(&self) -> Self {
        self.clone()
    }
}

impl Iterator for Voice {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        let sample = match self.ears {
            None => *self.samples.get(self.index)?,
            Some(ears) => *self.samples.get(self.index / 2)? * ears[self.index % 2],
        };
        self.index += 1;
        Some(sample)
    }
}

impl Source for Voice {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        match self.ears {
            None => ChannelCount::MIN,
            Some(_) => STEREO,
        }
    }
    fn sample_rate(&self) -> SampleRate {
        self.sample_rate
    }
    fn total_duration(&self) -> Option<Duration> {
        Some(self.clip_duration())
    }
}

pub fn register(app: &mut App, path: &Path, cues: Option<&Path>, muted: bool) -> io::Result<()> {
    let mut voice = Voice::read(std::fs::File::open(path)?)?;
    if let Some(path) = cues {
        let duration = voice.clip_duration();
        match std::fs::File::open(path).and_then(CueTrack::read) {
            Ok(track) if track.duration.abs_diff(duration) > MAX_CUE_DRIFT => {
                warn!(
                    "Voice cue duration {:?} differs from PCM {duration:?} by more than {MAX_CUE_DRIFT:?}. Using PCM lip sync.",
                    track.duration
                );
            }
            Ok(track) => voice.cues = Some(Arc::new(track)),
            Err(error) => warn!("Cannot load --voice-cues ({error}). Using PCM lip sync."),
        }
    }
    let clip = app.world_mut().resource_mut::<Assets<Voice>>().add(voice);
    app.insert_resource(PendingVoice { clip, muted })
        .add_systems(Update, play.run_if(resource_exists::<PendingVoice>));
    Ok(())
}

#[derive(Resource)]
struct PendingVoice {
    clip: Handle<Voice>,
    muted: bool,
}

type Ready = (
    With<bevy_vrm1::prelude::Initialized>,
    Without<crate::avatar::Waiting>,
    With<crate::expression::Performance>,
);

fn play(
    mut commands: Commands,
    roots: Query<(Entity, &ChildOf), Ready>,
    player: Query<(), With<crate::Player>>,
    clip: Res<PendingVoice>,
    mix: Res<crate::sound::Mix>,
) {
    if let Some((root, _)) = roots
        .iter()
        .find(|(_, parent)| player.contains(parent.parent()))
    {
        let mut settings = PlaybackSettings::REMOVE;
        settings.muted = clip.muted || mix.muted;
        commands
            .entity(root)
            .insert((AudioPlayer(clip.clip.clone()), settings));
        commands.remove_resource::<PendingVoice>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::uuid::Uuid;
    use std::fs;

    #[test]
    fn pcm_decoders_preserve_signed_endpoints_and_independent_cursors() {
        let mut bytes = [0u8; 800];
        for (index, pair) in [
            (0, [0x00, 0x80]),
            (1, [0xFF, 0x7F]),
            (2, [0xFF, 0xFF]),
            (3, [0x01, 0x00]),
            (4, [0x00, 0x40]),
            (5, [0x00, 0xC0]),
            (399, [0x34, 0x12]),
        ] {
            bytes[2 * index..2 * index + 2].copy_from_slice(&pair);
        }
        let clip = Voice::read(bytes.as_slice()).unwrap();
        assert_eq!(clip.clip_duration(), Duration::from_millis(25));
        let mut a = clip.decoder();
        let mut b = clip.decoder();

        let expected = [
            -1.0,
            32767.0_f32 / 32768.0,
            -1.0 / 32768.0,
            1.0 / 32768.0,
            0.5,
            -0.5,
        ];
        for &sample in &expected[..3] {
            assert_eq!(a.next(), Some(sample));
        }
        for sample in expected {
            assert_eq!(b.next(), Some(sample));
        }
        for &sample in &expected[3..] {
            assert_eq!(a.next(), Some(sample));
        }

        for decoder in [&mut a, &mut b] {
            for _ in 0..393 {
                assert_eq!(decoder.next(), Some(0.0));
            }
            assert_eq!(decoder.next(), Some(4660.0 / 32768.0));
            assert_eq!(decoder.next(), None);
            assert_eq!(decoder.next(), None);
        }
    }

    #[test]
    fn a_placed_clip_is_the_same_length_in_stereo_with_a_gain_for_each_ear() {
        let mono = Voice::pcm(vec![0.5, -1., 0.25], 48_000);
        let placed = mono.placed([1., 0.5]);
        assert!(Arc::ptr_eq(&mono.samples, &placed.samples));
        assert_eq!((mono.channels().get(), placed.channels().get()), (1, 2));
        assert_eq!(mono.total_duration(), placed.total_duration());
        assert_eq!(
            placed.collect::<Vec<_>>(),
            [0.5, 0.25, -1., -0.5, 0.25, 0.125]
        );
    }

    fn vowel_frame() -> Vec<u8> {
        (0..FRAME)
            .flat_map(|i| {
                let t = std::f32::consts::TAU * i as f32 / RATE_HZ as f32;
                let sample = (9000. * ((800. * t).sin() + (1200. * t).sin())) as i16;
                sample.to_le_bytes()
            })
            .collect()
    }

    // Register 500 ms of audible "aa" with the same loader used by the client.
    fn registered_voice(json: Option<&str>) -> Voice {
        let dir = std::env::temp_dir().join(format!("elnath-cues-{}", Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let pcm = dir.join("line.pcm");
        let cues = dir.join("line.json");
        fs::write(&pcm, vowel_frame().repeat(20)).unwrap();
        let mut app = App::new();
        app.init_resource::<Assets<Voice>>();
        if let Some(json) = json {
            fs::write(&cues, json).unwrap();
        }
        register(&mut app, &pcm, Some(&cues), true).unwrap();
        fs::remove_file(pcm).unwrap();
        if json.is_some() {
            fs::remove_file(cues).unwrap();
        }
        fs::remove_dir(dir).unwrap();
        let handle = &app.world().resource::<PendingVoice>().clip;
        app.world()
            .resource::<Assets<Voice>>()
            .get(handle)
            .unwrap()
            .clone()
    }

    fn assert_pcm(clip: &Voice, ms: u64) {
        let frame = clip.at(Duration::from_millis(ms));
        assert!(matches!(frame, VoiceFrame::Spectrum(_)));
        assert!(frame.weights()[0] > 0.9);
    }

    #[test]
    fn cue_track_overrides_pcm_only_during_the_clip() {
        let clip = registered_voice(Some(
            r#"{"metadata":{"soundFile":"line.wav","duration":0.5},
                    "mouthCues":[{"start":0,"end":0.2,"value":"E"},
                                 {"start":0.3,"end":0.4,"value":"X"}]}"#,
        ));
        let t = Duration::from_millis(100);
        assert!(matches!(clip.at(t), VoiceFrame::Cued(_)));
        assert_eq!(clip.at(t).weights(), [0., 0., 0., 0., 0.9]);
        for ms in [250, 350, 399] {
            let frame = clip.at(Duration::from_millis(ms));
            assert!(matches!(frame, VoiceFrame::Cued(_)));
            assert_eq!(frame.weights(), [0.; 5]);
        }
        assert_pcm(&clip, 400);
        assert_pcm(&clip, 475);
        assert_eq!(clip.at(t).weights(), [0., 0., 0., 0., 0.9]);
        assert_eq!(clip.at(Duration::from_millis(500)).weights(), [0.; 5]);
        assert_eq!(clip.decoder().count(), RATE_HZ / 2);
    }

    #[test]
    fn unavailable_invalid_and_empty_cues_keep_pcm() {
        for json in [
            None,
            Some("{}"),
            Some(r#"{"metadata":{"duration":0.5},"mouthCues":[]}"#),
            Some(
                r#"{"metadata":{"duration":0.5},"mouthCues":[{"start":0.2,"end":0.2,"value":"D"}]}"#,
            ),
        ] {
            assert_pcm(&registered_voice(json), 100);
        }
    }

    #[test]
    fn cue_duration_tolerance_is_inclusive_in_both_directions() {
        for duration in [0.44999, 0.45, 0.55, 0.55001] {
            let json = format!(
                r#"{{"metadata":{{"duration":{duration}}},"mouthCues":[{{"start":0,"end":0.4,"value":"F"}}]}}"#
            );
            let clip = registered_voice(Some(&json));
            if (0.45..=0.55).contains(&duration) {
                assert_eq!(clip.at(Duration::from_millis(100)).weights()[2], 0.95);
            } else {
                assert_pcm(&clip, 100);
            }
        }
    }

    #[test]
    fn voice_playhead_samples_the_playing_frame() {
        let mut bytes = vec![0; 2 * FRAME];
        bytes.extend(vowel_frame());
        let clip = Voice::read(bytes.as_slice()).unwrap();
        assert_eq!(clip.decoder().sample_rate().get(), RATE_HZ as u32);
        assert!(matches!(clip.at(Duration::ZERO), VoiceFrame::Spectrum(_)));
        assert_eq!(clip.decoder().count(), 2 * FRAME);
        assert_eq!(clip.at(Duration::ZERO).weights(), [0.; 5]);
        assert!(clip.at(Duration::from_millis(38)).weights()[0] > 0.9);
        assert_eq!(clip.at(Duration::from_millis(50)).weights(), [0.; 5]);
        bytes.push(0);
        assert!(Voice::read(bytes.as_slice()).is_err());
    }
}
