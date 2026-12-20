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

#[derive(Asset, TypePath, Clone)]
pub struct Voice {
    samples: Arc<[f32]>,
    cues: Option<Arc<CueTrack>>,
    index: usize,
}

impl Voice {
    pub(crate) fn pcm(samples: Vec<f32>) -> Self {
        Self {
            samples: samples.into(),
            cues: None,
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
            index: 0,
        })
    }

    pub fn at(&self, position: Duration) -> VoiceFrame {
        let cursor = (position.as_secs_f64() * RATE_HZ as f64) as usize;
        if let Some(track) = &self.cues {
            return VoiceFrame::Cued(if cursor < self.samples.len() {
                track.at(position.as_secs_f64())
            } else {
                [0.; 5]
            });
        }
        if cursor >= self.samples.len() {
            return VoiceFrame::Spectrum([0.; 5]);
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
        let sample = *self.samples.get(self.index)?;
        self.index += 1;
        Some(sample)
    }
}

impl Source for Voice {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        ChannelCount::MIN
    }
    fn sample_rate(&self) -> SampleRate {
        SampleRate::new(RATE_HZ as u32).unwrap()
    }
    fn total_duration(&self) -> Option<Duration> {
        Some(Duration::from_secs_f64(
            self.samples.len() as f64 / RATE_HZ as f64,
        ))
    }
}

pub fn register(app: &mut App, path: &Path, cues: Option<&Path>, muted: bool) -> io::Result<()> {
    let mut voice = Voice::read(std::fs::File::open(path)?)?;
    if let Some(path) = cues {
        voice.cues = Some(Arc::new(CueTrack::read(std::fs::File::open(path)?)?));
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
    use std::fs;

    #[test]
    fn cue_track_overrides_pcm_only_during_the_clip() {
        let dir = std::env::temp_dir().join(format!("elnath-cues-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let pcm = dir.join("line.pcm");
        let cues = dir.join("line.json");
        fs::write(&pcm, vec![0; RATE_HZ]).unwrap();
        let mut app = App::new();
        app.init_resource::<Assets<Voice>>();
        fs::write(&cues, "{}").unwrap();
        assert!(register(&mut app, &pcm, Some(&cues), true).is_err());
        assert!(!app.world().contains_resource::<PendingVoice>());
        let json = r#"{"metadata":{"soundFile":"line.wav","duration":1},
                       "mouthCues":[{"start":0,"end":1,"value":"E"}]}"#;
        fs::write(&cues, json).unwrap();
        register(&mut app, &pcm, Some(&cues), true).unwrap();
        fs::remove_file(pcm).unwrap();
        fs::remove_file(cues).unwrap();
        fs::remove_dir(dir).unwrap();
        let handle = &app.world().resource::<PendingVoice>().clip;
        let clip = app.world().resource::<Assets<Voice>>().get(handle).unwrap();
        let t = Duration::from_millis(100);
        assert!(matches!(clip.at(t), VoiceFrame::Cued(_)));
        assert_eq!(clip.at(t).weights(), [0., 0., 0., 0., 0.9]);
        assert_eq!(clip.at(Duration::from_millis(500)).weights(), [0.; 5]);
        assert_eq!(clip.decoder().count(), RATE_HZ / 2);
    }

    #[test]
    fn voice_playhead_samples_the_playing_frame() {
        let mut bytes = vec![0; 2 * FRAME];
        for i in 0..FRAME {
            let t = std::f32::consts::TAU * i as f32 / RATE_HZ as f32;
            let sample = (9000. * ((800. * t).sin() + (1200. * t).sin())) as i16;
            bytes.extend(sample.to_le_bytes());
        }
        let clip = Voice::read(bytes.as_slice()).unwrap();
        assert!(matches!(clip.at(Duration::ZERO), VoiceFrame::Spectrum(_)));
        assert_eq!(clip.decoder().count(), 2 * FRAME);
        assert_eq!(clip.at(Duration::ZERO).weights(), [0.; 5]);
        assert!(clip.at(Duration::from_millis(38)).weights()[0] > 0.9);
        assert_eq!(clip.at(Duration::from_millis(50)).weights(), [0.; 5]);
        bytes.push(0);
        assert!(Voice::read(bytes.as_slice()).is_err());
    }
}
