# Visible carried props and hand attachment

- Date — 2026-12-27 JST
- Tested commit — `2b24add2881640b7bdbe4da5bb4639126e5c6696`
- Base — `feat/client-149b-visible-carried-props` at `35afee1c9272fe5a90c91f7d9cd5544fc22f4f59`
- Host — Windows 11, Intel Core i7-11370H, Rust 1.100.1, unoptimized test profile. Two Cargo jobs and one test thread.

Gather displays a tied bundle across both palms. Forge displays a hammer in the right hand. The hand layer advances the reach at 60 Hz and eases over 0.30 s in either direction. Interruption hides the prop immediately. A bundle returns only after both arms reach support and both solves succeed in the current pose. The forearm and wrist share the axial turn, with wrist flexion preserved. A cancelled gesture retains its arms through the fade.

## Commands on the code commit

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass (exit 0) |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | Pass (exit 0), 0 warnings |
| `cargo test -p elnath_client -- carried_props hand_pose locomotion` | 105 passed, 0 failed, 0 ignored, 0 measured, 900 filtered out (882 unit, 11 motion QA, 3 QA suite, 4 render QA) |
| `python -I -B tools/audit_privacy.py` | Pass (exit 0), 0 findings |
| `git diff --check` and `git diff --check HEAD^ HEAD` | Pass (exit 0) |
| `python -I -B tools/audit_provenance.py` | Pass (exit 0), 60 assets and 898 crates |
| `python -I -B tools/generate_architecture_map.py --check` | Stale (exit 1). Index updates belong to the Wave #149 rollup. |

## Motion and performance

The CPU fixture starts with hanging arms and uses the arm dimensions from each bundled VRM. It samples 125 ticks spanning pickup, a strike interruption, resumption while walking, a stop and release. Each peak is the largest change between successive samples on either side. Rotation covers the upper arm, elbow and wrist in local space. Travel uses the propagated wrist in world space.

| Fixture | Peak rotation before | After | Peak wrist travel before | After |
| --- | ---: | ---: | ---: | ---: |
| Yura | 128.34° | 8.60° | 35.67 cm | 3.38 cm |
| Aster | 125.97° | 8.51° | 41.37 cm | 3.96 cm |

The baseline used the same motion probe with the new limits disabled. It also showed a bundle with one collapsed upper arm and displayed a bundle on the first tick of walking out of a wave. The regression checks enforce less than 12° and 6.5 cm per tick, check the return to the clip and exercise both props through the wave fade.

The warmed CPU test timed the same three systems on the Aster fixture using `Instant`. Each step ran clip restoration, pose with bilateral IK, and attachment. The test advanced the take to 0.4 s, warmed eight steps, then measured 10,000 steps in each of five separate runs of `warmed_pose_ik_and_attachment_allocate_nothing_and_keep_two_roots --nocapture`. The baseline used the same test-only instrumentation and unchanged runtime code. The timed loop excludes transform propagation, rendering and the cycle checks.

| Runtime | Five 10,000-step elapsed times (ms) | Median µs/step |
| --- | --- | ---: |
| Base | 794.14, 811.14, 903.67, 784.96, 808.67 | 80.87 |
| Tested commit | 986.92, 1050.01, 832.44, 821.01, 825.72 | 83.24 |

The median increased by 2.38 µs/step (2.9%). These are unoptimized CPU wall times with visible run-to-run variation. The baseline link briefly reached 89.2% host RAM. Subsequent links used `_LINK_="/DEBUG:NONE /INCREMENTAL:NO /OPT:NOREF,NOICF"` to limit linker memory. Both builds used the same Rust test profile.

The test-thread allocator counted 0 allocations across 10,000 warmed steps. Exactly two unparented prop entities retained their identities, two meshes and one shared material across 1,000 alternating tool and bundle pickup/release cycles.

## Callers checked

- The pose and attachment systems kept both palms under the bundle, restored the sampled clip and hid the bundle if either arm failed. The right hand alone could hold the hammer. Socket position error stayed within 0.1 mm over 54 combinations of side, scale, parent rotation and wrist flexion with authored roll.
- The carry take held at frame 131 of 263 while walking, released after the eight-second limit and faded over frames 185–217. A partial reach reversed on interruption and decayed after the carry was cancelled. Tea input and visibility checks covered both props and zero-duration frames.
- Solo gather and craft produced identical simulation digests, simulation saves and atlas save bytes with and without the presentation systems. The connected fixture injected owner changes through the in-process client's receive path and advanced the hand take while the server was paused. Duplicate updates, rejected work and orders produced no pickup.

## Limitations

CPU checks only. No GPU capture, GPU budget measurement or human playtest was run. Grip clearance and motion on rendered public and external avatars still need visual review. The rollup owns the architecture map, feature catalog, systems list and backlog. Independent review of the polished head remains pending.
