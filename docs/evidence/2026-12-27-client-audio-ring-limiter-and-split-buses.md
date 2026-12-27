# Client audio controls and true-peak processing

Code and tests at `e9051d7e52b7ce3ee189b499b74a1904f1a37393` on `f5a696f6e2537770e0a302d1ed28c47be7b6c7d3`. Only the two client audio modules changed.

## Session controls

Press a row key to mute or restore it. Hold Delete or Insert while pressing the key to lower or raise the level by five percentage points. Hold both to reset that row to 100% and unmute it. A mute preserves its level. The four linear gains default to 1.0. Capture ignores these keys.

| Key | Bus | Sources |
| --- | --- | --- |
| F2 | Environmental | All four ambient loops and incidental wind or rain |
| F3 | Movement | All footstep surfaces, jump, land and dodge |
| F4 | Crafting | Gather, forge, order, tea and the four craft feedback clips |
| F5 | Warning | Strikes, guard, combat edges and wildlife calls |

M still cuts one-shots and fades the loops and score. The score and dialogue remain master-only. The keyboard controls are session-only. The help card and locale files are unchanged. Tests inject feedback messages where live producers are absent.

The mixer drops inaudible requests before admission and releases suppressed effects before admitting new ones. Trims apply to the retained, limited base gain of each playing effect. Lowering then restoring a row cannot erase previous peak attenuation. The 0.98 peak-sum budget covers one-shots only. Tests exercise all 23 routes, a change before sink creation, edits on running sinks, row resets, master mute, 400 muted requests at capacity, and the 16-slot ceiling with four beds and one score. Dialogue remains outside the governor.

## Detector and limiter evidence

`mirrored_peaks_and_quiet_limiter_match_wrapping_stereo_bit_for_bit` compares `f32::to_bits` against a test-only wrapping detector and an always-filtering limiter reference. The two channels have different phases. Across 16,384 stereo frames, 32,768 detector peaks and 32,768 delayed outputs matched exactly. Inputs include quiet runs, adjacent values at the threshold, over-range impulses, alternating full-scale signs, ramps, seeded noise, non-finite values, signed zero and silence. No new sample discontinuity appeared on those transitions. The 22-frame delay, gain hold, release and smoothing remain active in both paths.

Every write updates both halves of a 24-element history. The contiguous window preserves newest-first tap order and sequential f32 accumulation. For 12 consecutive sanitized samples of magnitude at most 0.30, the largest absolute phase sum of 2.0228271484375 bounds reconstruction below 0.607 including rounding. Both that bound and the direct peak are below the 0.65 knee. Only then does the limiter request unity without filtering. Public peak measurement always filters.

`quiet_bound_skips_one_warm_stereo_second_and_resets_on_excursion` checks each coefficient row with a rounding allowance. After 11 warmup frames the FIR evaluation counters stayed unchanged for 48,000 qualifying frames on both channels. The first above-threshold magnitude restored filtering for the entire affected window.

| Source operations per second at 48 kHz stereo | Before | After |
| --- | ---: | ---: |
| Per-tap ring wrap checks | 4,608,000 | 0 |
| FIR products with no qualifying windows | 4,608,000 | 4,608,000 |
| FIR products with all windows qualified after warmup | 4,608,000 | 0 |

Each baseline count is 48,000 × 2 channels × 4 phases × 12 taps. The write cursor still wraps once per ring rotation. The mirror adds one store per channel sample and 48 bytes of history per channel. The limiter adds a magnitude comparison and a bounded counter update. Savings depend on actual post-gain samples. These are source operation counts, with no timing or CPU speedup claim.

## Verification on the code commit

Cargo ran after checking RAM at or below 85% and CPU at or below 95%, with a stop above 90% RAM. Single-job debug checks used `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, `RUSTC_WRAPPER` empty, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Passed |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | Passed |
| `cargo test -p elnath_client music_bus` | 11 passed, 0 failed, 1 ignored |
| `cargo test -p elnath_client sound` | 29 passed, 0 failed, 2 ignored |
| `python -I -B tools/audit_provenance.py` | Passed, 60 assets and 898 crates, zero errors |
| `python -I -B tools/audit_privacy.py` | Passed, zero findings |
| `git diff --check` and `git diff --check origin/main..HEAD` | Passed |

The `sound` filter also matched one `music` test and one `viseme` test. The three ignored cases were `profile_mix`, `profile_mixer` and the zero-volume device test `mixer_routes_and_mutes_live_sinks`. Tests used synthetic inputs and fake sinks. Human listening, index refresh and independent blind review are deferred to rollup. Device-level clicks, underruns and final mix peaks remain unmeasured.
