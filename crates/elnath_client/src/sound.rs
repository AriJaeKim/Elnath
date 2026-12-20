//! Original mono PCM, synthesized once. Reuse the local voice decoder and Bevy mixer.
use crate::{Player, atmosphere::Sky, secondary::Response, viseme::RATE_HZ, voice::Voice};
use bevy::{
    audio::{AddAudioSource, Volume},
    prelude::*,
};
use elnath_core::{ItemKind, Skill};
use elnath_net::OwnerState;
use elnath_sim::Weather;
use std::f32::consts::TAU;

#[derive(Clone, Copy, Debug, Message, PartialEq, Eq)]
pub(crate) enum Cue {
    Step,
    Jump,
    Land,
    Gather,
    Forge,
    Order,
    Wind,
    Rain,
}
use Cue::*;

const ALL: [Cue; 8] = [Step, Jump, Land, Gather, Forge, Order, Wind, Rain];

fn synth(cue: Cue) -> Vec<f32> {
    let ms = match cue {
        Step => 100,
        Jump => 160,
        Land => 220,
        Gather => 340,
        Forge => 950,
        Order => 1600,
        Wind | Rain => 6000,
    };
    let len = RATE_HZ * ms / 1000;
    let overlap = if matches!(cue, Wind | Rain) {
        RATE_HZ / 2
    } else {
        0
    };
    let mut pcm = Vec::with_capacity(len + overlap);
    let mut seed = 9273_u32 + cue as u32;
    let mut low = 0.;
    let mut mid = 0.;
    for i in 0..len + overlap {
        let t = i as f32 / RATE_HZ as f32;
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let white = seed as i32 as f32 / 2147483648.;
        low += 0.035 * (white - low);
        mid += 0.24 * (white - mid);
        let tone = |hz: f32| (TAU * hz * t).sin();
        let sample = match cue {
            Step => (0.11 * tone(152.) + 0.24 * mid) * (-46. * t).exp(),
            Jump => (0.15 * tone(118. + 380. * t) + 0.16 * low) * (-24. * t).exp(),
            Land => (0.23 * tone(112. - 164. * t) + 0.32 * mid) * (-19. * t).exp(),
            Gather => (mid - low) * (0.18 + 0.11 * tone(11.)) * (TAU * t / 0.68).sin(),
            Forge => {
                0.19 * tone(784.) * (-5. * t).exp()
                    + (0.12 * tone(2121.) + 0.08 * tone(3263.)) * (-13. * t).exp()
            }
            Order => [523.25, 659.25, 784., 1046.5]
                .into_iter()
                .enumerate()
                .map(|(i, hz)| {
                    let dt = (t - i as f32 * 0.075).max(0.);
                    0.105 * (TAU * hz * dt).sin() * (-3.3 * dt).exp() * (100. * dt).min(1.)
                })
                .sum(),
            Wind => low * (0.095 + 0.035 * tone(0.33) + 0.018 * tone(0.67)),
            Rain => 0.06 * mid + 0.014 * white + 0.03 * low,
        };
        let envelope = if overlap > 0 {
            1.
        } else {
            (t * 400.).min(1.) * ((len - i - 1) as f32 / (RATE_HZ as f32 * 0.025)).min(1.)
        };
        pcm.push(sample * envelope);
    }
    // Blend the continuing tail over the start, keeping the loop seam contiguous.
    for i in 0..overlap {
        let blend = i as f32 / overlap as f32;
        pcm[i] = pcm[len + i] * (1. - blend) + pcm[i] * blend;
    }
    pcm.truncate(len);
    pcm
}

#[derive(Resource)]
struct Bank([Handle<Voice>; ALL.len()]);

#[derive(Component)]
struct Bed(Cue);

#[derive(Resource, Default)]
pub(crate) struct Mix {
    pub muted: bool,
    capture: bool,
}

#[derive(Component)]
pub(crate) struct AudioLabel;

pub fn controls(app: &mut App) {
    app.init_resource::<crate::dialogue::Speech>()
        .init_resource::<Mix>()
        .add_message::<Cue>()
        .add_systems(PreUpdate, toggle.after(bevy::input::InputSystems))
        .add_systems(PostUpdate, movement);
}

pub fn register(app: &mut App, capture: bool) {
    app.add_audio_source::<Voice>().insert_resource(Mix {
        muted: capture,
        capture,
    });
    if !capture {
        app.add_systems(Startup, prepare).add_systems(
            PostUpdate,
            playback.after(movement).before(TransformSystems::Propagate),
        );
    }
}

fn prepare(mut commands: Commands, mut assets: ResMut<Assets<Voice>>) {
    let bank = Bank(ALL.map(|cue| assets.add(Voice::pcm(synth(cue)))));
    for cue in [Wind, Rain] {
        commands.spawn((
            Bed(cue),
            AudioPlayer(bank.0[cue as usize].clone()),
            PlaybackSettings::LOOP.with_volume(Volume::Linear(0.)),
        ));
    }
    commands.insert_resource(bank);
}

fn toggle(
    speech: Res<crate::dialogue::Speech>,
    keys: Res<ButtonInput<KeyCode>>,
    mut mix: ResMut<Mix>,
    mut labels: Query<&mut Text, With<AudioLabel>>,
) {
    if !mix.capture && keys.just_pressed(KeyCode::KeyM) {
        mix.muted = !mix.muted;
    }
    if mix.is_changed() || speech.is_changed() {
        for mut label in &mut labels {
            label.0 = speech.label(if mix.muted { "audio-off" } else { "audio-on" });
        }
    }
}

fn movement(
    player: Query<(), With<Player>>,
    rigs: Query<(&ChildOf, &Response)>,
    mut previous: Local<Option<(bool, bool)>>,
    mut cues: MessageWriter<Cue>,
) {
    let Some((_, response)) = rigs
        .iter()
        .find(|(parent, _)| player.contains(parent.parent()))
    else {
        *previous = None;
        return;
    };
    let (flying, side, moving) = response.gait.footfall();
    if let Some((airborne, last)) = previous.replace((flying, side)) {
        if airborne != flying {
            cues.write(if flying { Jump } else { Land });
        } else if !flying && moving && last != side {
            cues.write(Step);
        }
    }
}

// Only the owner's earned practice counts. A disappearing public order alone
// might have been filled by another player.
pub fn confirmed_work(old: &OwnerState, new: &OwnerState, cues: &mut MessageWriter<Cue>) {
    let increased = |skill| new.skills.xp(skill) > old.skills.xp(skill);
    if increased(Skill::Foraging) {
        cues.write(Gather);
    }
    for kind in ItemKind::RECIPES {
        if increased(kind.recipe().unwrap().skill) {
            let made = new.inventory.items().iter().any(|item| {
                item.kind == kind
                    && item.provenance.is_some()
                    && !old.inventory.items().contains(item)
            });
            cues.write(if made { Forge } else { Order });
        }
    }
}

fn playback(
    mut commands: Commands,
    mut cues: MessageReader<Cue>,
    bank: Res<Bank>,
    mix: Res<Mix>,
    sky: Res<Sky>,
    time: Res<Time>,
    mut sinks: Query<(&mut AudioSink, Option<&Bed>)>,
) {
    let wet = sky.0.weather >= Weather::Rain;
    let mut ready = false;
    for (mut sink, bed) in &mut sinks {
        if mix.is_changed() || sink.is_added() {
            if mix.muted {
                sink.mute()
            } else {
                sink.unmute()
            }
        }
        if let Some(bed) = bed {
            ready = true;
            let target = f32::from((bed.0 == Rain) == wet);
            let current = sink.volume().to_linear();
            let step = time.delta_secs() * 1.4;
            sink.set_volume(Volume::Linear(
                current + (target - current).clamp(-step, step),
            ));
        }
    }
    // With no output Bevy never attaches a sink. Keep only two pending beds,
    // never accumulate unplayable one-shots or replay them after unmuting.
    for cue in cues.read() {
        if ready && !mix.muted {
            commands.spawn((
                AudioPlayer(bank.0[*cue as usize].clone()),
                PlaybackSettings::DESPAWN,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_is_repeatable_finite_and_has_headroom() {
        for cue in ALL {
            let samples = synth(cue);
            assert_eq!(samples, synth(cue));
            assert!(samples.iter().all(|x| x.is_finite() && x.abs() < 0.7));
            assert!(samples.iter().any(|x| x.abs() > 0.012));
            if matches!(cue, Wind | Rain) {
                assert!((samples[0] - samples.last().unwrap()).abs() < 0.12);
            } else {
                assert_eq!(samples[0], 0.);
                assert_eq!(samples.last(), Some(&0.));
            }
            let voice = Voice::pcm(samples.clone());
            assert!(voice.decoder().eq(samples));
        }
    }

    #[test]
    #[ignore = "requires a local audio output, runs at zero volume"]
    fn mixer_routes_and_mutes_live_sinks() {
        use bevy::{audio::AudioPlugin, time::TimeUpdateStrategy};
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            AudioPlugin {
                global_volume: GlobalVolume::new(Volume::Linear(0.)),
                ..default()
            },
        ))
        .init_resource::<ButtonInput<KeyCode>>()
        .insert_resource(TimeUpdateStrategy::ManualDuration(
            std::time::Duration::ZERO,
        ))
        .insert_resource(Sky(elnath_sim::WorldClock::at(42, 0)));
        register(&mut app, false);
        controls(&mut app);
        app.finish();
        app.cleanup();
        app.update();
        app.world_mut().write_message(Order);
        app.update();
        let world = app.world_mut();
        assert_eq!(world.query::<&AudioSink>().iter(world).count(), 3);
        world
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyM);
        world.write_message(Forge);
        app.update();
        let world = app.world_mut();
        let mut sinks = world.query::<&AudioSink>();
        assert_eq!(sinks.iter(world).count(), 3);
        assert!(sinks.iter(world).all(|sink| sink.is_muted()));
    }

    #[test]
    fn missing_output_drops_cues_and_bounds_pending_players() {
        let mut app = App::new();
        app.init_resource::<Assets<Voice>>()
            .init_resource::<Time>()
            .init_resource::<Mix>()
            .insert_resource(Sky(elnath_sim::WorldClock::at(42, 0)))
            .add_message::<Cue>()
            .add_systems(Startup, prepare)
            .add_systems(PostUpdate, playback);
        for cue in ALL {
            app.world_mut().write_message(cue);
            app.update();
        }
        let world = app.world_mut();
        assert_eq!(world.query::<&AudioPlayer<Voice>>().iter(world).count(), 2);
        assert_eq!(world.query::<&Bed>().iter(world).count(), 2);
    }
}
