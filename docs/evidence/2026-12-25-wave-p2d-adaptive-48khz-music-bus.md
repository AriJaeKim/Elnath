# Wave P2-D (Audio): Gapless 48 kHz vertical music bus, Ma silence director, D-Dorian scale matrix, and 16-voice governor

- Date: 2026-12-25 JST
- Tested commit: `cae852769cd2029bef975ddd87fd6ca745f7f6a5`
- Base: `origin/main` at `ab29d41e82bf1810f0f884da9bad379561938a50`
- Host: Windows 11, x86_64 CPU, `rustc 1.100.1 (20ddd0171 2026-11-25)`, Python 3.14.7. Debug/test build, CPU only (no GPU run).

## Commands

Cargo ran in Windows PowerShell 5.1 with `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, and `CARGO_PROFILE_TEST_DEBUG=0` (host RAM at 49.1%).

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client music -- --test-threads=4` | 19 | 0 | 0 (641 filtered out) |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_client/src/music_bus.rs` | pass, exit 0 (0 findings across 1 runtime file) | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_client/src/music.rs crates/elnath_client/src/music_bus.rs` | pass, exit 0 (0 findings across 2 runtime files) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0 (0 findings) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass, exit 0 | 0 | 0 |

## Performance pass

- **Zero steady-state heap allocations:** Verified via the test binary's thread-local counting allocator (`heap::allocs`):
  - `music_bus::tests::music_bus_zero_heap_allocations_during_mix_and_iterator_next`: `0` allocations across `1,024` `mix_frame()` calls and `2,048` `Iterator::next()` calls with live atomic target updates.
  - `music_bus::tests::music_bus_true_peak_4x_bs1770_bounds_intersample_peaks_to_minus_1_5_dbtp`: `0` allocations across `512` `mix_frame()` calls while actively limiting `[0.65, 0.65, -0.65, -0.65]` intersample peaks through stack-resident 4x polyphase FIR filter state and fixed-size post-gain lookahead delay ring (`TruePeakDetector4x` / `TruePeakLimiter`).
  - `music_bus::tests::music_bus_mid_window_gain_ramp_impulses_stay_within_minus_1_5_dbtp_zero_allocs`: `0` allocations across the full one-shot + lookahead-drain counterexample stream (4 stems at `0.20`, master `1.0`, `+1.0` impulses at frames `21–22`, linear ramp to `1.0` after frame `0`).
  - `music::tests::music_director_context_stem_selection_and_zero_alloc_advance`: `0` allocations across `1,000` `MaDirector::advance(2_400)` ticks + context switches + `apply_to_controls()`.
  - `music::tests::music_voice_governor_enforces_cap_16_priority_stealing_and_zero_allocs`: `0` allocations across `500` mixed-priority `VoiceGovernor::request` / steal / `expire_finished` / `release` cycles (stack-resident `[Option<VoiceSlot>; 16]`).
  - `music::tests::music_voice_governor_sequence_rebase_and_id_wraparound_invariants`: `0` allocations across sequence rebase at `u64::MAX` and occupied `VoiceId` wraparound skipping.
- **Audio DSP safety and timing:**
  - Single shared stereo `frame_cursor` across up to `4` aligned `Arc<[f32]>` stems verified with `0`-sample drift across `12` gapless loop wraps (with fixed `TRUE_PEAK_LOOKAHEAD_SAMPLES = 22` frames / `0.458 ms` post-gain limiter latency documented via `TRUE_PEAK_LOOKAHEAD_SAMPLES`, `TRUE_PEAK_LOOKAHEAD_MS`, `lookahead_frames()`, and `lookahead_latency()`).
  - Click-free linear and raised-cosine gain ramping bounded strictly by `MAX_GAIN_STEP_PER_SAMPLE` (`1.0 / 1_200.0`, `25 ms` minimum full-scale ramp at `48_000 Hz`), including mid-ramp target reversals and mid-ramp `Linear <-> Cosine` curve switches at frame `300` (restarts from current gain and enforces `|gain_next - gain_prev| <= MAX_GAIN_STEP_PER_SAMPLE` on every frame through convergence).
  - Preallocated, stack-only **4x oversampled ITU-R BS.1770-4** (48-tap, 4 polyphase branches x 12 taps) true-peak detection paired with a fixed-size stack post-gain sample delay line (`[f32; 22]` per channel, `22` frames / `0.458 ms` at `48_000 Hz`, drained cleanly in one-shot mode without truncating trailing frames) enforces both sample peaks and reconstructed 4x true peaks `<= -1.5 dBTP` (`HEADROOM_LINEAR = 0.84139514`, with a `0.990` internal ceiling margin for finite-precision transitions and stream edges) across static `[0.65, 0.65, -0.65, -0.65]` intersample peaks, full 4-stem `+/-4.0` overdrive, and mid-window dynamic gain ramps (`0.20 -> 1.0` linear ramp into frames `21–22` impulses), while sanitizing `NaN`/`Inf` samples to `0.0`.
  - All 19 music unit tests complete in `0.02 s` on CPU; no 60 Hz simulation or GPU hot paths were modified (`N/A` for GPU frame time and simulation replay digest).

## Good coding practices pass

- Zero new crates added (`Cargo.toml` and `Cargo.lock` untouched); uses only `std`, existing `bevy::audio::Source`, `elnath_sim::{TimeOfDay, Weather}`, and `crate::mp3::Mp3Clip`.
- Strict disjoint file ownership maintained: only `crates/elnath_client/src/music_bus.rs`, `crates/elnath_client/src/music.rs`, 2 lines (`mod music; mod music_bus;`) in `crates/elnath_client/src/main.rs`, and this evidence file.
- Named constants with units (`MUSIC_RATE_HZ`, `HEADROOM_DBTP`, `HEADROOM_LINEAR`, `MAX_GAIN_STEP_PER_SAMPLE`, `TRUE_PEAK_OVERSAMPLE_FACTOR`, `TRUE_PEAK_TAPS_PER_PHASE`, `TRUE_PEAK_LOOKAHEAD_SAMPLES`, `TRUE_PEAK_LOOKAHEAD_MS`, `MA_SILENCE_MIN_RATIO`, `MA_SILENCE_MAX_RATIO`, `MAX_ACTIVE_VOICES`, `CONCERT_A4_HZ`), typed validation errors (`MusicBusError`), and zero non-test `.unwrap()` / `.expect(...)` (`lint_hotpaths.py --strict`: `0` findings).
- Blind-review hardening verified with dedicated regression tests:
  - Post-gain stereo sample buffering through the stack lookahead delay line (`[f32; TRUE_PEAK_LOOKAHEAD_SAMPLES]` per channel, `22` frames / `0.458 ms`) feeding actual ramped mixed samples into the 4x BS.1770-4 detector so mid-window target changes can never stale lookahead true-peak predictions (`music_bus_mid_window_gain_ramp_impulses_stay_within_minus_1_5_dbtp_zero_allocs`).
  - Independent next-bar tempo-change scheduling (`next_tempo_change_sample`) updating `bar_origin_sample` and re-quantizing pending phrase/silence transitions on the new bar grid.
  - Recomputing silence transition timestamps from `scheduled_downbeat_sample` when `set_pickup_beats(0)` is called mid-silence so `ActivePhrase` never starts early.
  - Separate ambient-eligible vs. combat sample accounting (`ambient_elapsed_samples`, `ambient_silence_samples`, `combat_samples`) so sustained combat never contaminates post-combat ambient *Ma* ratios or recovery decisions.
  - Checked bar/pickup boundary arithmetic (`checked_next_bar_boundary`, `checked_following_bar_boundary`, `checked_next_pickup_sample`) and explicit `clock_exhausted` termination near `u64::MAX`.
  - Direct fractional-MIDI nearest-pitch scale quantization (`quantize_midi_f64` / `quantize_hz`) avoiding semitone pre-rounding distortion.
  - `VoiceGovernor` stack-only sequence rebasing before `u64::MAX` overflow and occupied-ID skipping on `VoiceId` wraparound.
- Compile-time exact 12-TET MIDI-to-48-kHz LUT aligned with `sound.rs` D-Dorian chimes (`D3/A3/D4/D5/E5/A5/C6`) and exact zero-remainder bar/beat math across `72/80/90/96/120 BPM` at `48_000 Hz`.
- Strictly presentation-only: zero reads of wall-clock time (`SystemTime`/`Instant`), zero writes to `Journal`, and zero edits to simulation crates.

## Callers checked

None in shipped runtime playback yet. `crates/elnath_client/src/main.rs` declares `mod music;` and `mod music_bus;`, and `music.rs` exercises `MusicBusSource`, `MusicBusControls`, and `StemBuffer` from `music_bus.rs`, while `music_bus.rs` exercises `crate::mp3::Mp3Clip` decoding/conversion in unit tests. Runtime wiring into `sound.rs` and shared index updates (`ARCHITECTURE_MAP.md`, `FEATURE_CATALOG.md`, `SYSTEMS.md`, `BACKLOG.md`) are deferred to the follow-up rollup per wave ownership rules.

## Limitations

- Runtime playback wiring into `sound.rs` (spawning `MusicBusSource` into Bevy's audio sink and routing `VoiceGovernor` through `Cue` playback) is not wired in this disjoint leaf slice.
- Other `elnath_client` unit tests (641 filtered out), workspace headless crates (unchanged), GPU Vulkan QA suites, real audio-device listening tests, and a human playtest were not run.
- Tested on Windows 11 CPU only.
