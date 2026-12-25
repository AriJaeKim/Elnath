# Wave N2-C: 48 kHz Runtime MP3 Audio Pipeline (`nanomp3`) & `sound.rs` 48 kHz DSP Migration

- Date: 2026-12-25 JST
- Tested commit: `1b4dc9e576a49993914440f568a95b9ae5c10a31` (supersedes `941df918471b4c195768aa81aee7e9354363be58` and `d74d7003b5a6bb1017d9ae31386f663563a2ca4c` with blind-review P2 `ReservoirUnavailable` rejection fix)
- Base: `origin/main` at `902542705ba0540b27d1cd827f300621dd350f3d`
- Host: Windows x86_64, CPU-only debug test profile (`CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `build.rustc-wrapper=""`)

## Summary of Changes

1. **License-Clean 48 kHz Runtime MP3 Pipeline (`crates/elnath_client/src/mp3.rs`, `crates/elnath_client/Cargo.toml`, `Cargo.lock`):**
   - Pinned `nanomp3 = "=0.2.0"` (`MIT OR Apache-2.0`, `#![forbid(unsafe_code)]`; pulls only `nanomp3-core = 0.2.0` and already-locked `wide`) instead of enabling `bevy/mp3` (`symphonia`, `MPL-2.0`).
   - Added `Mp3Clip` (`Asset` + `Decodable`), `Mp3Decoder` (`Iterator<Item = f32>` + `bevy::audio::Source`), `Mp3Loader` (`AssetLoader` for `"mp3"`), `GaplessInfo`, `Mp3Error`, `parse_gapless_tag`, and `mp3::register`.
   - Enforces strict MPEG Layer III 48 kHz (`REQUIRED_SAMPLE_RATE_HZ = sound::SFX_RATE_HZ = 48_000`) mono/stereo decoding into `Arc<[f32]>`.
   - Parses Xing/Info/LAME `ENC_DELAY` and `ENC_PADDING` tags for sample-accurate gapless trimming (accounting for the 529-sample Layer III synthesis delay).
   - Decodes and validates every physical MPEG audio frame via `nanomp3::Decoder` independently of gapless PCM trimming (checking Layer III, 48 kHz sample rate, constant channel count, finite samples, and `MAX_DECODED_SAMPLES` across all physical frames while emitting only the trimmed PCM range), rejects `nanomp3::DecodeError::ReservoirUnavailable` with typed `Mp3Error::ReservoirUnavailable` instead of silently skipping physical frames, and validates both declared Xing/Info audio-frame count (`Mp3Error::FrameCountMismatch`) and final trimmed interleaved sample length (`Mp3Error::SampleCountMismatch`).
   - Enforces bounded streaming input reads (`MAX_MP3_INPUT_BYTES = 16 MiB` via chunked `AsyncReadExt::read` with zero unbounded `read_to_end`) and bounded decoded PCM output (`MAX_DECODED_SAMPLES = 34,560,000` samples = 6 min 48 kHz stereo `f32`, plus capped upfront `Vec::with_capacity`) to prevent OOM bombs, with typed errors and zero panics/unwraps.
2. **48 kHz `sound.rs` DSP Migration & 16 kHz `viseme.rs` Decoupling (`crates/elnath_client/src/sound.rs`, `crates/elnath_client/src/voice.rs`, `crates/elnath_client/src/main.rs`):**
   - Added `pub const SFX_RATE_HZ: u32 = 48_000` in `sound.rs` while leaving `viseme::RATE_HZ = 16_000` untouched for lip-sync.
   - Extended `Voice` with an explicit `sample_rate: SampleRate` field (`16_000` Hz for `Voice::read`, caller-specified `SFX_RATE_HZ` for `Voice::pcm`), eliminating the pre-existing `.unwrap()` in `Voice::sample_rate`.
   - Replaced all hardcoded 16 kHz 1-pole and SVF filter coefficients in `sound.rs` with matched-Z `one_pole_alpha(cutoff_hz, rate_hz)` (`1 - exp(-2*pi*fc/fs)`), `svf_tune(centre_hz, rate_hz)` (`2*sin(pi*fc/fs)`), and `noise_psd_gain(rate_hz)` (`sqrt(fs / 16_000)`) so filter cutoffs and noise loudness remain invariant at 48 kHz.
   - Wired `mp3::register(app)` inside `sound::register` and declared `mod mp3;` in `main.rs`.

## Commands (Latest Tested Commit `1b4dc9e576a49993914440f568a95b9ae5c10a31`)

Note: `elnath_client` is a binary crate (`src/main.rs`, no `src/lib.rs`), so unit-test filters target `--bin elnath_client`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client mp3 -- --test-threads=4` | 8 | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py` | pass (exit 0; 0 new findings, 0 findings in `mp3.rs`) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings; verified after evidence commit) | 0 | 0 |

### Prior Commit Verification (`941df918471b4c195768aa81aee7e9354363be58`)

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client mp3 -- --test-threads=4` | 7 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client sound -- --test-threads=4` | 12 | 0 | 1 ignored (opt-in local audio output test) |
| `python -I -B tools/lint_hotpaths.py` | pass (exit 0; 0 new findings, 0 findings in `mp3.rs`) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |

### Prior Full-Crate Verification (`d74d7003b5a6bb1017d9ae31386f663563a2ca4c`)

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client -- --test-threads=4` (`unittests src/main.rs`) | 626 | 0 | 6 ignored (opt-in GPU/audio-device/release-profile tests) |
| `cargo test -p elnath_client -- --test-threads=4` (`tests/motion_qa.rs`) | 2 | 0 | 8 ignored (opt-in Vulkan GPU tests) |
| `cargo test -p elnath_client -- --test-threads=4` (`tests/qa_suite.rs`) | 0 | 0 | 3 ignored (opt-in Vulkan GPU tests) |
| `cargo test -p elnath_client -- --test-threads=4` (`tests/render_qa.rs`) | 0 | 0 | 4 ignored (opt-in Vulkan GPU tests) |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 898 crates, 42 assets, 0 errors) | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py` | pass (exit 0; 0 new findings, -1 removed in `voice.rs`) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |

## Per-Slice Gates (`docs/TOOL_RULESET.md §3`)

- **Performance Pass:** Verified `sound::tests::hot_path_audio_evaluation_never_allocates` reports `0` heap allocations on steady-state audio evaluation; all procedural 48 kHz clips are synthesized once at startup; `Mp3Loader` uses fixed 16 KiB stack chunk reads with capped pre-allocation (`MAX_INITIAL_CAPACITY_SAMPLES`) and stack-buffered `nanomp3::Decoder` single-pass decoding without upfront seek-index scans or extra heap scratch buffers.
- **Good Coding Practices Pass:** Strict `#![forbid(unsafe_code)]` dependency (`nanomp3 0.2.0`), zero `.unwrap()` / `.expect()` in `mp3.rs` and `voice.rs`, all limits and cutoffs named as unit-suffixed constants (`_HZ`, `_BYTES`, `_SAMPLES`), explicit typed `Mp3Error` variants, and zero simulation/replay coupling (`live::tests::localized_speech_changes_hud_and_visemes_but_not_replay` and all `elnath_client` replay checks pass).

## Callers Checked

- `mp3::register`, `Mp3Clip`, `Mp3Decoder`, `Mp3Loader`, `parse_gapless_tag`: Exercised via `sound::register` (verified in `sound::tests::capture_plays_nothing_and_ignores_the_mute_key`) and all 8 `mp3::tests` (`decodes_valid_48khz_mono_and_stereo_mp3_frames`, `parses_xing_and_info_lame_gapless_tags_and_trims_delay_and_padding`, `rejects_non_48khz_and_midstream_format_changes`, `rejects_malformed_truncated_and_oversized_inputs_without_panicking`, `rejects_reservoir_unavailable_frames_including_with_valid_declared_frame_count`, `rejects_xing_declared_frame_count_truncation_and_overrun_for_mono_and_stereo`, `validates_trailing_frames_beyond_large_gapless_padding`, `registers_mp3_clip_asset_and_loader_in_bevy_app`).
- `sound::SFX_RATE_HZ`, `sound::one_pole_alpha`, `sound::svf_tune`, `sound::synth`, `sound::synth_step`, `sound::synth_rain_muffled`, `sound::synth_nocturne`, `sound::prepare`, `sound::register`: Exercised via all 12 non-ignored `sound::tests` (`sfx_rate_is_48khz_decoupled_from_16khz_viseme_and_preserves_cutoffs`, `pcm_is_repeatable_finite_and_has_headroom`, `surface_footsteps_are_bounded_non_silent_and_spectrally_distinct`, `action_cues_are_bounded_click_free_and_distinct`, `roof_muffled_rain_is_low_passed_and_ducks_smoothly_under_shelter`, `hot_path_audio_evaluation_never_allocates`, `capture_plays_nothing_and_ignores_the_mute_key`, `missing_output_drops_cues_and_bounds_pending_players`, and others).
- `voice::Voice` (`Voice::read`, `Voice::pcm`, `Source::sample_rate`) and `viseme::RATE_HZ`: Exercised via all 4 `voice::tests`, 2 `viseme::tests`, 4 `viseme::lipsync_cues::tests`, and 2 `expression::tests` confirming 16 kHz lip-sync and `--voice-pcm` remain decoupled and bit-for-bit functional.

## Limitations

- **No live audio hardware audition or Vulkan GPU capture run** was performed in this slice (`sound::tests::mixer_routes_and_mutes_live_sinks` and the 15 opt-in Vulkan GPU tests remained ignored). Perceptual A/B listening of 48 kHz procedural SFX and real LAME-encoded `.mp3` BGM tracks on live audio output remains for human playtest / rollup verification.
- **Shared docs intentionally deferred to rollup:** `docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, and `docs/BACKLOG.md` were not edited per strict disjoint file ownership; `python -I -B tools/generate_architecture_map.py` must be run during rollup.
