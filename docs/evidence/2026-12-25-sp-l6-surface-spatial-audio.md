# Silver Palace L6-Audio: Surface-Aware Procedural Footsteps, Wet Cobble Splashes & Roof-Muffled Rain

- Date: 2026-12-25 JST
- Tested commit: `f89573e3f72bf9fbd142973cf75f17e0da059a94`
- Base: `origin/main` at `94645d3910886a651b5c870d6837d8bcd8920b35`
- Host: Windows 11, 11th Gen Intel Core i7-11370H @ 3.30 GHz, 31.8 GB RAM, debug build (`CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_BUILD_JOBS=1`). No GPU or audio-hardware run.

## Commands

RAM usage stayed around 45%–47% before every build.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client sound -- --test-threads=1` | 11 | 0 | 1 (`mixer_routes_and_mutes_live_sinks`, requires local audio output) |
| `cargo test --locked -p elnath_client --bin elnath_client mute_and_stride_cues_leave_replay_unchanged -- --test-threads=1` | 1 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 (884 crates, 42 assets, 0 errors) | 0 | 0 |
| `git diff --check origin/main` | pass, exit 0 | 0 | 0 |

## Acoustic measurements

Synthesized once at `Startup` (16 kHz mono PCM, `Voice::pcm`, reused via `Handle<Voice>`):

| Clip | Length (ms) | Peak | RMS | Zero-crossing rate (Hz) | >60 ms tail RMS |
|---|---|---|---|---|---|
| `Surface::DryCobble` | 95 | 0.458 | 0.0654 | 7126.3 | 0.0021 |
| `Surface::WetCobble` | 195 | 0.519 | 0.1038 | 9164.1 | 0.0447 |
| `Surface::MeadowGrass` | 150 | 0.054 | 0.0163 | 1620.0 | — |
| `Surface::TimberPorch` | 145 | 0.350 | 0.0748 | 241.4 | — |
| `BedKind::Rain` (open) | 6000 | < 0.7 | 0.0199 | 5751.3 | — |
| `BedKind::RainMuffled` (sheltered) | 6000 | < 0.7 | 0.0168 | 665.0 | — |
| `BedKind::Nocturne` (dusk/night) | 6000 | < 0.7 | 0.0258 | 572.0 | — |

- All 4 surface clips are repeatable, finite, click-free at boundaries (`pcm[0] == 0.0`, `pcm[last] == 0.0`), bounded well inside `[-1.0, 1.0]` with `< 0.55` peak headroom (leaving safe margin under deterministic per-step gain variation up to `1.11x`).
- `RainMuffled` reduces zero-crossing rate by 88.4% relative to open `Rain` via a cascaded 2-pole low-pass filter, while `target_gains` ducks total rain gain to 58% when fully sheltered indoors and transitions smoothly under eaves and porch hoods.
- `Nocturne` fades in during `TimeOfDay::Dusk` and `TimeOfDay::Night` while keeping the 4-bed linear gain sum `<= 1.0`.

## Performance pass

- All PCM clips (cues, 4 footstep surfaces, muffled rain, nocturnal wind-chime bed) are synthesized once at `Startup` in `prepare` and played from cached `Handle<Voice>` handles.
- `hot_path_audio_evaluation_never_allocates` verified `0` heap allocations across 256 evaluations of `shelter_factor`, `detect_surface`, `step_variation`, `target_gains`, and `Fade::advance` using `crate::heap::allocs`.
- No GPU shaders, meshes, or draw calls changed (GPU timing `N/A`, CPU-only presentation audio slice).

## Good coding practices pass

- Uses the locked Bevy `0.20.1` audio mixer and existing `Voice` PCM decoder with zero new crates (`Cargo.lock` untouched).
- Strict single simulation authority: `sound.rs` reads presentation resources (`Sky`, `Shade`, `Valley`, `Paving`, `Player` `Transform`) only, never mutates `RegionJournal`, and `mute_and_stride_cues_leave_replay_unchanged` passed with matching replay digests.
- Named constants with units for clip lengths, low-pass coefficients, porch/eave dimensions (`facade::EAVE_M`), shelter feathering, and pitch/gain micro-variation bounds.
- Non-finite coordinates and out-of-range shelter values are sanitized before use.
- Capture mode (`--smoke`, `--qa-suite`, etc.) registers neither `prepare` nor `(blend, playback)` and ignores `KeyCode::KeyM`, verified by `capture_plays_nothing_and_ignores_the_mute_key`.

## Callers checked

- `crates/elnath_client/src/main.rs`: calls `sound::register(&mut app, output.is_some())`; unchanged signature and capture silence verified by unit tests.
- `crates/elnath_client/src/live.rs`: calls `sound::controls`, `sound::dodges`, and emits `Cue::Step`/`Jump`/`Land`/`Gather`/`Forge`/`Order`; exercised by `live::tests::mute_and_stride_cues_leave_replay_unchanged` (pass).
- `crates/elnath_client/src/atmosphere.rs`, `hud.rs`, `locomotion.rs`, `online.rs`, `practice.rs`, `tea.rs`, `voice.rs`: all existing `Cue`, `Mix`, `AudioLabel`, `MAX_FADE_STEP`, and `confirmed_work` interfaces remain compatible and compile cleanly under `cargo clippy --locked -p elnath_client --all-targets -- -D warnings`.

## Limitations

- `sound::tests::mixer_routes_and_mutes_live_sinks` was ignored because it requires a live local audio output device.
- No human listening test, live playtest, or hidden Vulkan GPU capture was run on this slice.
- `docs/ARCHITECTURE_MAP.md` and `docs/FEATURE_CATALOG.md` were intentionally left untouched to preserve strict parallel-slice file disjointness (to be regenerated during wave rollup).
