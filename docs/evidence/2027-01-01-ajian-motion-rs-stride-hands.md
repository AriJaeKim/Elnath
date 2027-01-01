# Fitted swing clearance and conversational hands

- Date 2027-01-01 JST
- Commit 1 `091021429a0651946bf34ce814dc6c94ef2edb09` (rebased onto `origin/main` `487e2ae1a9f6ae05fe1f91ac5ce313342fcc1557` with regenerated `docs/ARCHITECTURE_MAP.md`; this slice's touched motion, sound, Cargo, and NOTICE files — `ajian_gait.rs`, `conversational_hands.rs`, `gait_continuity.rs`, `gesture_track.rs`, `locomotion.rs`, `sound.rs`, `Cargo.toml`, `Cargo.lock`, `NOTICE` — are bit-identical to pre-rebase tested commit `b700fec7ff98d1f021e331eda0835d4aa1a0c177`, while the rebase onto `487e2ae1` brought in PR #248's nine unrelated Rust files and four non-map docs)
- Pre-rebase tested commit `b700fec7ff98d1f021e331eda0835d4aa1a0c177` (base `a4b7c261df4e8b866a3c6652154e39a8ea6a8e6c`; Cargo clippy and the 1,581-test client suite ran on `b700fec7` before rebase, while `generate_architecture_map.py --check`, `audit_privacy.py`, `audit_provenance.py`, and `cargo fmt --all -- --check` were re-verified on rebased Commit 1 `09102142`; exact-head CI covers the combined tree)
- Windows 11 Pro, Ryzen 7 7800X3D, unoptimized debug. Cargo used `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_TEST_DEBUG=0`. Tests reused the sibling Cargo cache at `../t3-ccafd58e-a0645f829635d1e6/target`.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | exit 0 | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | exit 0 | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client -- --test-threads=2` | 1581 in 1764.30 s | 0 | 11 ignored by default, eight release profiles or benchmarks, two Vulkan crowd tests and one audio output test |
| `elnath_client-72fdda27db63d551.exe --test-threads=2 --nocapture fitted_stride_preserves player_acknowledges a_spoken_line_moves speaking_never_allocates steep_grades_and_a_crease a_brief_release_never_snaps_a_leg` | 6 in 70.51 s | 0 | 1586 filtered, included in full invocation above |
| `python -I -B tools/generate_architecture_map.py` | exit 0 before implementation commit | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | exit 0, no findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | exit 0, 60 assets and 899 crates | 0 | 0 |
| `git diff --check HEAD^ HEAD` | exit 0 | 0 | 0 |

The full test executable SHA-256 was `fb2e85f82a805f3e9a92699d362e96ee0704c0b054bd8cabb479f3e185b7c861`. Local redirected test log SHA-256 was `44a1dfd821a6fd9d7d2f39e98d3db147a7a2cb92a5def69063f7cbd5b093b6a7`.

## Callers checked

- `secondary::solo` and `replicated` feed the same presentation gait. `locomotion::register` warms `ajian_gait::LIFT`. `Gait::foot_path` blends the two fitted curves through `swing_lift` during the upper half of swing. The client suite passed 142 locomotion tests including curved support, slope, curb, pivot, teleport, releases and landing. The 4.5 m/s Aster run at grade 0.5 peaked at 0.049966216 rad pitch error, below 3 degrees.
- `dialogue::present_reply` emits `Reply`. `locomotion::react` selects `Gestures::talk` for the speaker and `acknowledge` for the player. `Gait::advance` checks free hands before `converse`. `locomotion::pose` calls `speaking` and `Hands::blend_speech`. Two 420-tick CPU rig comparisons against empty greetings measured peak arm, wrist and index joint differences of 1.265319, 0.312679 and 0.123035 rad for the player and 1.567443, 0.688858 and 0.221307 rad for the resident. Both returned within 0.001 rad. Both-arm offers and bows retain priority.
- `gestures_follow_the_game_and_leave_replay_unchanged` and `locomotion_and_secondary_motion_leave_jump_and_walk_digest_unchanged` passed. No simulation, journal, networking, save, RNG or world generation changes.

## Performance

- Zero allocations across 512 phase samples at each of 1.55, 3.025 and 4.5 m/s. Peak extra fractions of full lift were 0.007461, 0.006832 and 0.006231. Travel stayed identical and the lower half of the arc was unchanged. The warmed 240-tick live IK and pinning check and 400-tick interrupted speech check also measured zero allocations.
- Synthetic CPU comparison extracted the base and tested Rust functions into one local debug harness using the test build's libraries. Each iteration sampled two foot paths and one beat, rotating through the three speeds at zero acceleration and 90 phases with alternating leads. After 2,000 warmups per version, nine alternating pairs of 50,000 iterations gave medians of 1.56915 us before and 2.21343 us after. Cold initialization of the two 64-entry tables took 68.9823 ms once. Harness SHA-256 `27f4ed47c876c92f61f8109f15aacc862ec31d810fe686e5b740be23867d06f2`. This measures sampling only. No frame-time or GPU budget conclusion.
- The final full run started at 62.9% RAM and 51% CPU. Shared host load fluctuated. CPU samples reached 100% during earlier concurrent work, above the 95% guard. The late RAM monitor reported a rounded peak of 90% without triggering the greater-than-90% stop. Timings are approximate.

## Good coding practices and limitations

- The pinned MIT dependency `AriJaeKim/ajian-motion-rs` at `c451782e7cbbae79dc8dd93636d5b6541056b168` supplies `stride::phase::mean` and `conversational_hands::Decision::sample`. Fixed arrays bridge glam 0.30.10 and 0.33.12. Local viseme planning, limits, grip arbitration and terrain fitting remain in use. No allocating route or cue planner runs. See [NOTICE](../../NOTICE).
- Initial Clippy flagged an existing lazy fallback in `sound::playback`. Using `map_or` preserves surface selection. An early suite was stopped after the test fixture changed. A second run stopped after reproducing a 16.060036 rad/s change on brief release and 0.05397597 rad steep-grade pitch error. The final correction fades with acceleration and caps upper-arc lift at 0.75%. Both original limits passed unchanged.
- No hidden GPU run, capture, human playtest, release profile, remote CI or independent review. The 1080p GPU p95 gate and blind review remain open before rollup. No visual quality claim.
