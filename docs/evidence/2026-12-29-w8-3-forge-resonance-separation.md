# W8-3 (Pass 15 E42): shorten the late Forge ring to separate repeated strikes

- Date: 2026-12-29 JST
- Tested commit: 169db72f70dfa2dd00a539809ec11cb515b415e6
- Base: main at 190cb3639929b3c0aedb5ea19fe2ec6526383adf
- Host: Windows 11 x86_64 CPU workstation, debug

## Change

In `synth(Cue::Forge)`, the 784 Hz ring is also multiplied by `exp(-10 * max(0, t - 0.08))`. The factor is exactly 1 up to 80 ms. The upper partials, clip length, bank, voice governor, limiter, captions and event count are unchanged.

## Commands

Environment: `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, `RUSTC_WRAPPER=` (empty), `CARGO_PROFILE_DEV_DEBUG=0`, `RUST_TEST_THREADS=1`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bins sound -- --test-threads=1 --nocapture` | 32 | 0 | 2 ignored (`mixer_routes_and_mutes_live_sinks` needs a local audio output, `profile_mixer` is a release timing profile); 1265 filtered out |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, 0 findings) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

## Measurements

Long (784 Hz) component relative to the base, each over one period:

| Time | Measured | `exp(-10 * (t - 0.08))` |
|---|---|---|
| 120 ms | 0.6709 | 0.6703 |
| 180 ms | 0.3682 | 0.3679 |
| 240 ms | 0.2021 | 0.2019 |

- Peak amplitude: 0.357752562 before and after.
- First 80 ms (3840 samples): bit-identical to the base.
- Knee: what the damping removes stays within `0.19 * 10 * (t - 0.08)` at every sample, so there is no step.
- Admission: two Forge cues 120, 180 and 240 ms apart each held a governor slot, and both played at gain 1.0.
- Other cues: a temporary test, not committed, hashed the PCM of all 13 `Cue` and 10 `Feedback` clips on the base and with the change. Only `Forge` differed (`e40c299e7b1978b5` to `5f3537cc64457dea`). The `Forge` first-80 ms hash (`59e0c96389d0e302`) matched. This ran before the commit, with the same synthesis code.

## Performance and coding practices

- Performance: the clip is synthesized once when the bank is prepared. The change adds one `exp` per Forge sample (45600 samples) and nothing per frame. Not timed.
- Coding practices: one named constant, no new dependency, inline tests for the changed cue, `CraftFinish` and admission.

## Callers checked

- `Cue::Forge` writers: `live.rs` (solo craft) and `sound::confirmed_work` (online snapshots). Neither changed. Admission was exercised by writing the cue message into the mixer on fake sinks, not by playing through either writer.
- `CraftFinish`: unchanged, checked against its formula.

## Limitations

- Nobody listened to the sound, and no audio device or GPU run was made.
- The tests show the mixer admits close pairs. They do not show that gameplay input or online snapshots produce two Forge cues 120 to 240 ms apart.
- Only the filtered `sound` tests ran, not the full workspace suite.
