//! Optional local audition. Drive the player's face from the audio playhead.
use crate::viseme::{self, FRAME, RATE_HZ, Weights};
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
    index: usize,
}

impl Voice {
    pub(crate) fn pcm(samples: Vec<f32>) -> Self {
        Self {
            samples: samples.into(),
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
        Ok(Self { samples, index: 0 })
    }

    pub fn at(&self, position: Duration) -> Weights {
        let cursor = (position.as_secs_f64() * RATE_HZ as f64) as usize;
        if cursor >= self.samples.len() {
            return [0.; 5];
        }
        let start = cursor
            .saturating_sub(FRAME / 2)
            .min(self.samples.len() - FRAME);
        viseme::spectrum(&self.samples[start..start + FRAME])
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

pub fn register(app: &mut App, path: &Path, muted: bool) -> io::Result<()> {
    let voice = Voice::read(std::fs::File::open(path)?)?;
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
);

fn play(
    mut commands: Commands,
    roots: Query<(Entity, &ChildOf, Has<crate::silk::Aster>), Ready>,
    player: Query<(), With<crate::Player>>,
    clip: Res<PendingVoice>,
    mix: Res<crate::sound::Mix>,
) {
    if let Some((root, _, bundled)) = roots
        .iter()
        .find(|(_, parent, _)| player.contains(parent.parent()))
    {
        let mut settings = PlaybackSettings::REMOVE;
        settings.muted = clip.muted || mix.muted;
        // Leave authored VRMA expression tracks alone unless voice playback
        // was explicitly requested on a local override.
        let mut entity = commands.entity(root);
        if !bundled {
            use crate::expression::Performance;
            use bevy_vrm1::prelude::ExpressionOverrides;
            entity
                .insert((Performance::new(root), ExpressionOverrides::default()))
                .observe(
                    |event: On<Remove<AudioPlayer<Voice>>>, mut commands: Commands| {
                        commands
                            .entity(event.event_target())
                            .try_remove::<(Performance, ExpressionOverrides)>();
                    },
                );
        }
        entity.insert((AudioPlayer(clip.clip.clone()), settings));
        commands.remove_resource::<PendingVoice>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn voice_playhead_samples_the_playing_frame() {
        let mut bytes = vec![0; 2 * FRAME];
        for i in 0..FRAME {
            let t = std::f32::consts::TAU * i as f32 / RATE_HZ as f32;
            let sample = (9000. * ((800. * t).sin() + (1200. * t).sin())) as i16;
            bytes.extend(sample.to_le_bytes());
        }
        let clip = Voice::read(bytes.as_slice()).unwrap();
        assert_eq!(clip.decoder().count(), 2 * FRAME);
        assert_eq!(clip.at(Duration::ZERO), [0.; 5]);
        assert!(clip.at(Duration::from_millis(38))[0] > 0.9);
        assert_eq!(clip.at(Duration::from_millis(50)), [0.; 5]);
        bytes.push(0);
        assert!(Voice::read(bytes.as_slice()).is_err());
    }
}
