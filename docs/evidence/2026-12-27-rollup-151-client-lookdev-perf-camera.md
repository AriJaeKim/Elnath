# Desktop rendering, camera and controller checks · 2026-12-27 JST

## Blind review fixes · 2026-12-27 JST

Fix commit 1 `4983b1b25c24b02aa7fbde1e08a0b84bcbd98469` follows the reviewed
head `0ea450f324b0f72baa75a1b31364e01ac8a38a82`. Both fix commits share the `crates` tree
`459eb4f46365fe5b5be5c72a8539eedb7c2c2f79`. Fix commit 2 changes only evidence.
The earlier full-suite and workspace results below belong to the original integration.

All four new regressions failed against the reviewed code before the fixes
(`cargo test -p elnath_client --bin elnath_client -- delayed_garment_preserves photo_page`,
0 passed, 4 failed, 1,023 filtered out).

- `switch` in `MeshLodPlugin` keeps the distance decision separate from the mesh on
  screen. The tests establish Far at 40 m or Medium at 20 m, then hold at
  33 m or 15 m while a garment arrives. Body, hull and garment show Near
  together for publication, then return to Far or Medium together.
- `follow` → `Director::photograph` → `PhotoCameraRig::place` uses the rig yaw
  and pitch when the sightline is vertical. PageUp raises the eye and tilts
  the camera down. PageDown reverses both. Each test checks heading throughout
  two wall and recovery cycles and compares the orientation at the wall
  with the one at full reach.

| Local check on fix commit 1 | Result |
|---|---|
| `cargo fmt --all -- --check` | Clean |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | Clean |
| `cargo test -p elnath_client -- mesh_lod framing` | 59 passed, 0 failed, 2 Vulkan crowd tests ignored, 966 unit and 18 integration tests filtered |
| `python -I -B tools/generate_architecture_map.py --check` | Current |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `git diff --check` and `git diff --check HEAD^ HEAD` | Both clean |

Local log SHA-256 digests

| Run | SHA-256 |
|---|---|
| Four regressions before fixes | `a02c93e291ee271267058aed16f3da16e58676c73420c690fbc5da4c0155753f` |
| Client Clippy | `634d7fc49bfa69dd05d9ec36f32b052acd9f94a2f8255b916bb84718ad148227` |
| Focused client tests | `be790296c87f24f21229fd10c5f642072a8f31eda35765e02c6416afc20f84c5` |

## Original integration

Commit 1 `9c7f938c4b8b78bb9af5be8cd42bbf84f9f30718` on `origin/main` at `381e1538fe937ecc36a7c8afc6c1146b7e7f8814`.
The integrated `crates` tree is `2256377787e38acf4e622ee7e808096a32a7c675`.
Commit 2 adds only this report. Windows, Ryzen 7 7800X3D, CPU only.
Cargo ran sequentially with two build jobs, one test thread, no compiler wrapper
and debug symbols disabled for the dev and test profiles.

| Slice and measurements | Verified remote tip |
|---|---|
| [Silk skin highlights](2026-12-27-lookdev-polymath41-dual-lobe-skin-specular.md) | `a66badf3057a38fc6980c72f7e8d217a75c4e964` |
| [Leaf and impostor mips](2026-12-27-client-polymath43-foliage-coverage-mips.md) | `94833458e134cc8150476e2bf610029f078afbfc` |
| [Rain shelter](2026-12-27-client-m2-rain-shelter-grid.md) | `8fdcdb13b7cdcbe197e670d926a19075559f54cd` |
| [Camera and gamepad focus](2026-12-27-client-p0-camera-wall-and-gamepad-focus.md) | `a872740c8e8d0912f8ef767a70f7f07381faead4` |
| [Mesh LOD publication](2026-12-27-client-polymath23-byte-budgeted-lods.md) | `feb31a2b35b382cd327f8f2565139727ba38ba57` |

All five tips merged cleanly in a squash integration. A separate dry run with
`tools/rollup_merge.py` from the pinned base also found no conflicts.

## Delayed garment regression · Polymath 2.3 P2

Before the fix, `cargo test -p elnath_client --bin elnath_client -- late_garment_retries_a_delayed_asset_at_stationary_far_distance`
failed on the combined slices (0 passed, 1 failed, 1,022 filtered out).
The body stayed at Far after the garment asset arrived. The one-shot
`Added<Mesh3d>` filter had already expired.

`adopt_late` now marks unresolved parts with `AwaitingLodMesh`. Despawning
the part removes its pending state. The expanded test reserves a handle via
`reserve_handle()`, attaches two garments, despawns one, and waits three
updates in total before inserting the mesh. The camera stays 40 m away.
The surviving marker clears on adoption. Body, hull and garment show Near
during publication and switch together on the next update. The test checks
the exact Far garment handle and a group size of three. Blocking workers
make the arrival sequence deterministic. Separate queue tests cover async
publication.

## Local commands on the original integration commit

| Command | Passed | Failed | Skipped or filtered |
|---|---|---|---|
| `cargo fmt --all -- --check` | clean | 0 | 0 |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean | 0 | 0 |
| `cargo test -p elnath_client -- silk paint impostor atmosphere framing input mesh_lod` | 191 | 0 | 2 Vulkan crowd checks ignored, 830 unit and 18 integration tests filtered |
| `cargo test -p elnath_client` | 1,017 | 0 | 24 ignored, 0 filtered |
| `python -I -B tools/generate_architecture_map.py --check` | current | 0 | 0 |
| `python -I -B tools/audit_shaders.py` | 11 shaders, 0 warnings | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | 60 assets, 898 crates | 0 | 0 |
| `python -I -B tools/audit_locales.py` | 251 keys and 214 panel keys per locale | 0 | 0 |
| `python -I -B tools/audit_save_compat.py` | protocol 13 | 0 | 0 |
| `git diff --check` and `git diff --check origin/main HEAD` | both clean | 0 | 0 |

Unit tests passed 1,014 with 9 ignored. Motion QA passed 3 with 8 ignored.
The QA suite ignored 3 and render QA ignored 4. The 24 exclusions comprise
17 Vulkan tests, 6 release profiles or benchmarks and 1 audio-device test.
The delayed garment regression passed in both client runs.

The first full run was interrupted after 688 passes. The load guard stopped
a second attempt after 294 passes. The final run paused five times for CPU
load and exited successfully. Only that complete run counts above. The focused tests also appear in the full suite.

## Callers checked and performance

The measurements below come from the linked slice records. The combined
tests exercised the corresponding paths.

- Silk’s `sun_specular` mixes 70% broad and 30% narrow GGX on Hybrid and
  Endfield skin and faces. The maximum integrated sun change was 2.02%
  across 32 views and three spreads. The uniform remains 192 bytes.
- `paint::leaf_sheet` and `Impostor::bake` adjust coverage at bake time.
  The atlas check covers 512 frame-level pairs. Combined median CPU bake
  time was 1,575.41 ms before and 1,527.96 ms after, with no extra shader
  instructions, draws or texture bytes. Tiny leaf mips approximate coverage.
- `atmosphere::spawn` builds the shelter grid used by `animate`. All 100,000
  queries agreed with a linear scan. Roof tests fell 97.22% from 2,025,852
  to 56,297. Ten warmed storm frames allocated nothing in `animate`.
- `follow` and `Director::gameplay_reach` reduced the largest per-frame 3D
  eye step by **77.7%+** at 3–13 m and 30/60/144 Hz. The reduction was
  **>82%** at 4 m at all three rates and in 32 of 33 cases overall.
  Checks cover all four near-plane corners at a 1 cm gap, photo yaw at zero
  reach, and `read_pad` releasing controls on focus loss. A single unoptimized
  4,096-query sample took 11.06 ms before and 18.28 ms after, with zero
  allocations in both runs. This does not establish a timing trend.
- `MeshLodPlugin` runs `switch` before `work`. Async publication budgets
  4 MiB per frame. An oversized indivisible result takes a frame alone.
  Blocking captures bypass the budget. The FIFO fixture published
  4,194,304, 4, 4,194,308 and 4 bytes across four updates. Warmed
  `switch` and `work` allocated nothing in the slice fixture.

## Coding practices and limitations

The changes reuse Bevy ECS, the existing mesh tiers, Silk materials, roof
predicates and controller release path. No dependency, journal, replay
format or simulation authority changed. Path gating skipped hosted headless
Clippy and tests on the reviewed head. Desktop checks ran locally.

No hidden GPU captures, GPU timings, physical controller session or human
playtest ran. The 1080p p95 budget, visual quality and transfer times remain
unverified. The fixes await independent review on the new head.

## Original integration log SHA-256

| Run | SHA-256 |
|---|---|
| Pre-fix reproducer | `ef0f397eb63e7a2a94d432891c2adcc62953050e773bd30a53763dced994225b` |
| Focused client tests | `ed1436e994fe0c4329a83d3f122687a1262db545a9163565639b918827bf051a` |
| Workspace Clippy | `16f7638559cb51720fcdfefc778431827f3aff9102c70d7fc2691ab9deb4962b` |
| Complete client suite | `d2eca03bc7e9bbf3d9cd15fd63c93562676664ba62bc60e7431f6cdd34e77f19` |
| Architecture check | `40fb6a5ead0ccbd832b1979b8fae4e715fd67e8cdc017b539435960ab272dfb9` |
| Shaders | `8c9c60339815b2c4b9389ed2f98e753e6d0c2b3af39180f74dea0e4927b13982` |
| Privacy | `965f3d847c80319b2ee81be9ade352a158bdc3bde7eb06e141c666ab33359181` |
| Provenance | `635f58e33e618dd3f8ec3f20a6f79a251fe10057cb87a735e7e50d896e96e692` |
| Locales | `3c5b8f007f384d056768c5458352d20e350a0aaa6bf66c7bcf4d355bd41434b1` |
| Save compatibility | `f8199d90ebf98514c0ece3f402e77870ed3f54a6eb36489ffe18ff7e020e2cd2` |
