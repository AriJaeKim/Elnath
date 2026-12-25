# Adaptive music bus and voice cap in the live client

- Date: 2026-12-26 JST
- Tested commit: ae56f208865e0c4462ded9f1ff5c09851d19ea64
- Base: main at 05f00b057dc48e1b32fed93da99fa6cd00f29dd7
- Host: Windows 11 Pro, CPU only, debug build. One test used the default audio output at zero volume.

The client composes four 12 s stereo stems at startup (pad, pluck, melody, percussion; 80 BPM, D *Yo* scale) and plays them through one `MusicBusSource`. `MaDirector` reads the same `Sky` clock as the light and rain. That clock comes from `RegionJournal` in solo play and from `online::Snapshot` in online play, as the HUD's does. M fades the score and beds to silence in about 0.2 s and stops effects at once. The score, four ambient beds and one-shot effects share 16 voices through `VoiceGovernor`.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- sound:: music:: music_bus::` | 38 | 0 | 1 ignored (needs an audio output, run below) |
| `cargo clippy --locked -j 2 -p elnath_client --bin elnath_client -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- --ignored mixer_routes_and_mutes_live_sinks` | 1 | 0 | 0 |
| `cargo clippy --locked -j 2 -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client` | 758 | 0 | 6 ignored (one is the audio output test above, the other five were not run) |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | fail, exit 1 | The map is stale. The integrator regenerates it for the rollup. |

## Callers checked

| Behavior | Caller | Check |
|---|---|---|
| Hour and weather steer the score | `sound::register` -> `score` -> `conduct`, after `atmosphere::read_sky` | `music_context_follows_world_clock_and_weather` runs solo from Dawn to Morning, and joins a loopback zone just before a weather change and an hour change. It compares the scale and stem gains with the clock on every frame. |
| M silences everything | `sound::controls` -> `toggle` -> `blend` | `mute_silences_music_and_effects` uses fake sinks that behave like Bevy's. `mixer_routes_and_mutes_live_sinks` uses real ones. |
| Capture adds no score | `sound::register` with `capture` | `capture_mode_opens_no_music_sink` |
| Replay is untouched | `conduct`, `blend`, `playback` | `music_leaves_replay_unchanged` plays 35 s of the same input with and without the score, compares digests, then replays the journal. |
| At most 16 voices | `playback` -> `Voices::play` -> `VoiceGovernor::request` | `a_flood_of_cues_keeps_music_beds_and_combat_within_the_voice_cap` |
| Stems loop cleanly | `compose` -> `synth_stem` | `stems_are_repeatable_seamless_and_leave_headroom` |

Five faults were injected to test the tests: music that ignores mute, a fixed hour, a score in capture mode, a refused voice that plays anyway, and a key press leaking from `conduct`. The first four were caught. The replay test missed the leaked key, was corrected, and then caught it by digest. The faults were removed before the commit.

Measured in the debug build: composing takes 0.92 s, and all four stems at full gain reach 0.058 RMS and 0.256 peak. The dry footstep is 0.052 RMS and the wind bed 0.007. The stems hold about 18 MB.

## Limitations

- **Capture modes still open the audio device.** `AudioPlugin`, part of `DefaultPlugins` in `main.rs`, opens the default output while it is built, before `sound::register` runs. This predates the slice. Capture creates no score, music sink or effect player, but the device stays open. A fix has to disable `AudioPlugin` for captures in `main.rs`. It also has to stop `sound.rs`, `mp3.rs` and `voice.rs` from calling `add_audio_source` there, because those systems need `AudioOutput`.
- Nobody has listened to the score. Its balance against effects is unjudged, and it is much louder than the wind bed.
- The director changes stem gains, not notes. The stems repeat every 12 s and do not follow the *In* scale it picks for some contexts. Its tempo stays at 80 BPM.
- `combat_intensity` is 0 until slice 2A.
- The director runs on frame time and the stems on the device clock, so phrase edges can drift from the bar line. The drift was not measured.
- An effect that loses its voice to a more urgent one stops abruptly. Spoken dialogue in `voice.rs` is outside the 16 voices.
- Startup cost in a release build is unknown.

## Proposed index text

For the integrator. This slice does not edit the indexes.

`docs/FEATURE_CATALOG.md`, replacing the Wave P2-D (Audio) row (line 636 at the base):

> | Adaptive score that follows the hour and weather, silenced by M, with at most 16 sound players | `sound::register` -> `score` (`MusicBusSource`, `MusicBusControls`, `MaDirector`) -> `conduct` reads `Sky` (solo `RegionJournal`, online `Snapshot`); `blend` mutes; `playback` -> `VoiceGovernor::request` | `music_context_follows_world_clock_and_weather`, `mute_silences_music_and_effects`, `capture_mode_opens_no_music_sink`, `music_leaves_replay_unchanged`, `a_flood_of_cues_keeps_music_beds_and_combat_within_the_voice_cap`, `stems_are_repeatable_seamless_and_leave_headroom`, plus 19 `music` / `music_bus` tests of the limiter, ramps, silence and stealing | **Live & Wired** in solo and online play. Combat intensity is 0 until slice 2A. No human listening check. [Wiring evidence](evidence/2026-12-26-wire-1c-adaptive-music-bus.md), [bus evidence](evidence/2026-12-25-wave-p2d-adaptive-48khz-music-bus.md). |

The brief names row 727. At the base that line is "No interiors or general pathfinding". The audio limitation is line 731, "Limited audio and no live combat/mastery wiring". Replace its first two sentences, "Procedural effects and optional voice playback are local. Voice can drive facial animation.", with:

> Procedural effects, a four-stem score and optional voice playback are local. The score repeats a 12 s loop whose stem gains follow the hour and weather. It does not react to combat, and nobody has judged it by ear. Capture modes play nothing but still open the default audio device. Voice can drive facial animation.
