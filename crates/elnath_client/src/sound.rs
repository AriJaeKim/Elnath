//! Original mono PCM, synthesized once. Reuse the local voice decoder and Bevy mixer.
use crate::{
    Player, RegionJournal, atmosphere::Sky, secondary::Response, viseme::RATE_HZ, voice::Voice,
};
use bevy::{
    audio::{AddAudioSource, Volume},
    prelude::*,
};
use elnath_core::{ItemKind, Skill};
use elnath_net::OwnerState;
use elnath_sim::Weather;
use std::{f32::consts::TAU, time::Duration};

/// Any system plays a one-shot by writing its cue: `sounds.write(Cue::Guard)`
/// with a `MessageWriter<Cue>`. `playback` owns the clips, the mute setting and
/// capture silence. Writing `Wind` or `Rain` is not useful, they already loop.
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
    Dodge,
    LightStrike,
    HeavyStrike,
    Guard,
    TeaSip,
}
use Cue::*;

// In declaration order. `Bank` is indexed by discriminant.
const ALL: [Cue; 13] = [
    Step,
    Jump,
    Land,
    Gather,
    Forge,
    Order,
    Wind,
    Rain,
    Dodge,
    LightStrike,
    HeavyStrike,
    Guard,
    TeaSip,
];

fn synth(cue: Cue) -> Vec<f32> {
    let ms = match cue {
        Step => 100,
        Jump => 160,
        Land => 220,
        Gather => 340,
        Forge => 950,
        Order => 1600,
        Wind | Rain => 6000,
        Dodge => 340,
        LightStrike => 170,
        HeavyStrike => 480,
        Guard => 460,
        TeaSip => 320,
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
    // State-variable filter that carries the moving air of a dodge or a slash.
    let (mut below, mut band) = (0., 0.);
    for i in 0..len + overlap {
        let t = i as f32 / RATE_HZ as f32;
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let white = seed as i32 as f32 / 2147483648.;
        low += 0.035 * (white - low);
        mid += 0.24 * (white - mid);
        // Rises then falls as the body passes, or drops with the blade.
        let centre_hz = match cue {
            Dodge => 550. + 1500. * (TAU * t / 0.48).sin().max(0.),
            _ => 900. + 1600. * (-22. * t).exp(),
        };
        let tune = 2. * (TAU / 2. * centre_hz / RATE_HZ as f32).sin();
        below += tune * band;
        let above = white - below - 0.7 * band;
        band += tune * above;
        let tone = |hz: f32| (TAU * hz * t).sin();
        // Decaying partials struck at `start` seconds, silent before it.
        let struck = |start: f32, partials: [(f32, f32, f32); 4]| -> f32 {
            let dt = (t - start).max(0.);
            partials
                .into_iter()
                .map(|(hz, gain, decay)| gain * (TAU * hz * dt).sin() * (-decay * dt).exp())
                .sum()
        };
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
            Dodge => {
                let air = (TAU * t.min(0.24) / 0.48).sin().max(0.).powi(2);
                let boot = (t - 0.19).max(0.);
                0.2 * band * air + 0.3 * mid * (120. * boot).min(1.) * (-34. * boot).exp()
            }
            LightStrike => 0.15 * above * (-30. * t).exp(),
            HeavyStrike => {
                // Integrated phase of a 190 to 50 Hz drop.
                let phase = TAU * (50. * t + 10. * (1. - (-14. * t).exp()));
                (0.38 * phase.sin() + 0.11 * (2.76 * phase).sin()) * (-8. * t).exp()
                    + 0.3 * mid * (-26. * t).exp()
            }
            Guard => {
                struck(
                    0.,
                    [
                        (1760., 0.15, 9.),
                        (2894., 0.12, 13.),
                        (4231., 0.09, 19.),
                        (5873., 0.06, 30.),
                    ],
                ) + 0.12 * above * (-190. * t).exp()
            }
            // The cup touches its saucer, then settles.
            TeaSip => {
                let cup = [
                    (2637., 0.09, 24.),
                    (4108., 0.06, 33.),
                    (5920., 0.035, 48.),
                    (7010., 0.015, 70.),
                ];
                struck(0., cup) + 0.45 * struck(0.085, cup)
            }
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

/// Wind and rain loop gains. They never sum above 1.
fn ambience(weather: Weather) -> Vec2 {
    match weather {
        Weather::Clear => Vec2::new(0.6, 0.),
        Weather::Breeze => Vec2::new(1., 0.),
        Weather::Rain => Vec2::new(0., 0.75),
        Weather::Storm => Vec2::new(0.25, 0.75),
    }
}

const CROSSFADE_PER_S: f32 = 0.7;
const MUTE_FADE_PER_S: f32 = 5.;
/// A stalled frame advances the fades by no more than this, so gain never jumps.
pub(crate) const MAX_FADE_STEP: Duration = Duration::from_millis(50);

#[derive(Default)]
struct Fade {
    /// Both gains move on a straight line and arrive together.
    beds: Vec2,
    level: f32,
}

impl Fade {
    fn advance(&mut self, weather: Weather, muted: bool, elapsed: Duration) {
        let dt = elapsed.min(MAX_FADE_STEP).as_secs_f32();
        self.beds = self
            .beds
            .move_towards(ambience(weather), CROSSFADE_PER_S * dt);
        let step = MUTE_FADE_PER_S * dt;
        self.level += (f32::from(!muted) - self.level).clamp(-step, step);
    }

    fn gains(&self) -> Vec2 {
        self.beds * self.level
    }

    fn silent(&self, muted: bool) -> bool {
        muted && self.level == 0.
    }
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
            (blend, playback)
                .chain()
                .after(movement)
                .before(TransformSystems::Propagate),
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

/// Follows the simulation, so any input that starts a dodge is heard once.
/// A save resumed during a dodge stays quiet.
pub fn dodges(
    journal: Res<RegionJournal>,
    mut previous: Local<Option<bool>>,
    mut cues: MessageWriter<Cue>,
) {
    let dodging = journal.sim().dodge(0).is_some();
    if previous.replace(dodging) == Some(false) && dodging {
        cues.write(Dodge);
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

fn blend(
    mix: Res<Mix>,
    sky: Res<Sky>,
    time: Res<Time>,
    mut fade: Local<Fade>,
    mut sinks: Query<(&mut AudioSink, Option<&Bed>)>,
) {
    if sinks.iter().any(|(_, bed)| bed.is_some()) {
        fade.advance(sky.0.weather, mix.muted, time.delta());
    }
    let gains = fade.gains();
    for (mut sink, bed) in &mut sinks {
        let silent = if let Some(bed) = bed {
            let gain = if bed.0 == Rain { gains.y } else { gains.x };
            sink.set_volume(Volume::Linear(gain));
            fade.silent(mix.muted)
        } else {
            mix.muted
        };
        if silent && !sink.is_muted() {
            sink.mute();
        } else if !silent && sink.is_muted() {
            sink.unmute();
        }
    }
}

fn playback(
    mut commands: Commands,
    mut cues: MessageReader<Cue>,
    bank: Res<Bank>,
    mix: Res<Mix>,
    beds: Query<(), (With<Bed>, With<AudioSink>)>,
) {
    // With no output Bevy never attaches a sink. Keep only two pending beds,
    // never accumulate unplayable one-shots or replay them after unmuting.
    for cue in cues.read() {
        if !beds.is_empty() && !mix.muted {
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

    // Mean sign changes per second, a plain measure of brightness.
    fn crossings_hz(samples: &[f32]) -> f32 {
        let flips = samples.windows(2).filter(|w| w[0] * w[1] < 0.).count();
        flips as f32 * RATE_HZ as f32 / samples.len() as f32
    }

    #[test]
    fn action_cues_are_bounded_click_free_and_distinct() {
        const EDGE: usize = RATE_HZ / 1000;
        let clips = [Dodge, LightStrike, HeavyStrike, Guard, TeaSip].map(synth);
        for pcm in &clips {
            let peak = pcm.iter().fold(0_f32, |peak, x| peak.max(x.abs()));
            assert!(pcm.iter().all(|x| x.is_finite()));
            assert!((0.05..=0.95).contains(&peak), "peak {peak}");
            // Silent at both ends, and quiet for the first and last millisecond.
            assert_eq!((pcm[0], pcm[pcm.len() - 1]), (0., 0.));
            let (start, end) = (&pcm[..EDGE], &pcm[pcm.len() - EDGE..]);
            assert!(start.iter().all(|x| x.abs() < 0.4 * peak));
            assert!(end.iter().all(|x| x.abs() < 0.02 * peak));
            assert!(pcm.len() < RATE_HZ / 2);
        }
        let [dodge, light, heavy, guard, tea] = clips.each_ref().map(|pcm| crossings_hz(pcm));
        assert!(light > 2. * heavy && guard > 2. * heavy && tea > guard);
        assert!(light > dodge && dodge > heavy);
        assert!(clips[1].len() < clips[2].len());
    }

    const SKIES: [Weather; 4] = [
        Weather::Clear,
        Weather::Breeze,
        Weather::Rain,
        Weather::Storm,
    ];
    const FRAME: Duration = Duration::from_millis(16);

    fn settled(weather: Weather) -> Fade {
        Fade {
            beds: ambience(weather),
            level: 1.,
        }
    }

    #[test]
    fn weather_crossfades_are_bounded_smooth_and_survive_a_stall() {
        for from in SKIES {
            for to in SKIES {
                for elapsed in [Duration::ZERO, FRAME, Duration::from_secs(9), Duration::MAX] {
                    let mut fade = settled(from);
                    let (start, end) = (ambience(from), ambience(to));
                    let low = start.element_sum().min(end.element_sum()) - 1e-4;
                    let high = start.element_sum().max(end.element_sum()) + 1e-4;
                    for _ in 0..200 {
                        let old = fade.gains();
                        fade.advance(to, false, elapsed);
                        let new = fade.gains();
                        assert!(new.is_finite() && new.cmpge(Vec2::ZERO).all());
                        assert!(new.cmple(Vec2::ONE).all());
                        assert!((low..=high).contains(&new.element_sum()));
                        assert!(new.distance(old) <= 0.0351);
                    }
                    let goal = if elapsed.is_zero() { start } else { end };
                    assert_eq!(fade.gains(), goal);
                }
            }
        }
        // Weather that turns again halfway continues from the current gains.
        let mut fade = settled(Weather::Clear);
        for i in 0..400 {
            let old = fade.gains();
            fade.advance(SKIES[i / 20 % 4], false, FRAME);
            assert!(fade.gains().distance(old) < 0.012);
        }
    }

    #[test]
    fn mute_fades_to_exact_silence_and_back() {
        let mut fade = settled(Weather::Storm);
        for muted in [true, false] {
            for _ in 0..20 {
                let old = fade.gains();
                fade.advance(Weather::Storm, muted, FRAME);
                assert!(fade.gains().distance(old) < 0.08);
            }
            assert_eq!(fade.silent(muted), muted);
            let goal = if muted {
                Vec2::ZERO
            } else {
                ambience(Weather::Storm)
            };
            assert_eq!(fade.gains(), goal);
        }
        // Weather keeps moving while muted, so unmuting resumes the current sky.
        for _ in 0..200 {
            fade.advance(Weather::Clear, true, FRAME);
        }
        assert!(fade.silent(true) && fade.gains() == Vec2::ZERO);
        assert_eq!(fade.beds, ambience(Weather::Clear));
    }

    #[test]
    fn capture_plays_nothing_and_ignores_the_mute_key() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::audio::AudioPlugin::default(),
        ))
        .init_resource::<ButtonInput<KeyCode>>()
        .insert_resource(Sky(elnath_sim::WorldClock::at(42, 0)));
        controls(&mut app);
        register(&mut app, true);
        for cue in ALL {
            app.world_mut().write_message(cue);
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(KeyCode::KeyM);
            app.update();
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .reset_all();
        }
        let world = app.world_mut();
        assert!(world.resource::<Mix>().muted);
        assert_eq!(world.query::<&AudioPlayer<Voice>>().iter(world).count(), 0);
        assert!(!world.contains_resource::<Bank>());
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
        for cue in [Order, Dodge, LightStrike, HeavyStrike, Guard, TeaSip] {
            app.world_mut().write_message(cue);
        }
        app.update();
        let world = app.world_mut();
        assert_eq!(world.query::<&AudioSink>().iter(world).count(), 8);
        world
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyM);
        world.write_message(Forge);
        app.update();
        let world = app.world_mut();
        let mut sinks = world.query::<&AudioSink>();
        // Forge was dropped. Short cues may already have finished.
        assert!((2..=8).contains(&sinks.iter(world).count()));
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
            .add_systems(PostUpdate, (blend, playback).chain());
        for cue in ALL {
            app.world_mut().write_message(cue);
            app.update();
        }
        let world = app.world_mut();
        assert_eq!(world.query::<&AudioPlayer<Voice>>().iter(world).count(), 2);
        assert_eq!(world.query::<&Bed>().iter(world).count(), 2);
    }
}
