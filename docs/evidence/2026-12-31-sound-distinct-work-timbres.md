# Distinct work-completion timbres for Gather, Forge and Order

- Date: 2026-12-31 JST
- Tested commit: d1a4cd3e1dc7e4bbef8ea9835d97bd8e647f2f84
- Base: main at 71ba29b98f50b969c53458ce3eb73e6c0bc980f7
- Host: Windows 11, CPU only, debug profile, rustc 1.100.1, `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client sound:: -- --test-threads=2 --nocapture` | 39 | 0 | 2 ignored; 1474 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | 0 | 0 |

## Measurements

From `work_cues_separate_by_attack_and_brightness_at_matched_loudness` on the rendered 48 kHz PCM. All clips are 600 ms (28,800 samples).

| Cue | Attack, 10% to 90% (ms) | Spectral centroid (Hz) | RMS | Peak |
|---|---|---|---|---|
| Gather | 179.812 | 1185.7 | 0.042001 | 0.350842 |
| Forge | 7.604 | 6498.9 | 0.042007 | 0.467000 |
| Order | 49.458 | 379.7 | 0.042020 | 0.162793 |

Attack is taken on a trailing 10 ms moving RMS, against its largest value, so the Forge figure is limited by the window and is an upper bound on its onset. The centroid is the DFT magnitude-weighted mean from 0 to 24 kHz over the whole clip, zero-padded to 32,768 samples. RMS is over the whole clip and is not frequency weighted.

## Callers checked

`sound::confirmed_work` and `live` write the `Gather`, `Forge` and `Order` cues; neither changed. `sound::prepare` builds their clips through `synth`, and `playback` plays them. The `sound::` tests cover mixer routing, bus gains, the voice budget, mute, capture silence and two close Forge strikes. `vfx` and `locomotion` react to the cue values and not to the audio, and were not changed.

## Limitations

- CPU PCM verification only. Nobody has listened to the cues. No speaker, headphone or GPU run.
- Audibility under the rain bed was not measured or modelled.
- Equal unweighted RMS is not equal perceived loudness. The bright Forge strike may sound louder than the low Order fifth, and Order may be weak on small speakers.
- Clip lengths changed from 340, 950 and 1600 ms to 600 ms. Order is now a fifth instead of a four-note arpeggio.
- Only the `sound::` filter of the client tests was run.
