# Victorian PBR streets, rain, ambient occlusion, contact shadows, lamp glow and noir grade

- Date: 2026-12-24 JST
- Tested commit: `5f7c3f1a98531747e130152288a81c49e7cf12cb`. The commit that adds this file changes nothing else.
- Base: `origin/main` at `982e3945`, merged with Silver Palace PR 1 at `f8c68774` (merge commit `949dfaed`)
- Host: Windows 11, Ryzen 7 7800X3D, 31.1 GiB RAM, RTX 2080 Ti (driver 621.40, Vulkan). Tests ran on a debug build. The figures below come from a release build.

## Commands

Cargo ran with `-j 2`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test -p elnath_client -j 2 -- --test-threads=2` | 443: 441 in the client binary, 2 in `motion_qa` | 0 | 13: 12 need Vulkan and ran below, `mixer_routes_and_mutes_live_sinks` needs an audio output and was not run |
| `cargo test -p elnath_client -j 2 --test qa_suite -- --ignored --test-threads=1` | 2 | 0 | 0 |
| The same with `--test motion_qa` | 6 | 0 | 0 |
| The same with `--test render_qa` | 4 | 0 | 0 |
| `elnath_client --render-qa DIR --render-qa-part <part>`, release build, for `timing`, `fit`, `shade` and `look` | 4 | 0 | 0 |
| The `look` part again with a private local avatar | 1 | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -j 2 -- -D warnings` | pass, exit 0 | | |
| `cargo fmt --all -- --check` | pass, exit 0 | | |
| `python -I -B tools/audit_provenance.py` | pass, exit 0: 884 crates, 41 assets, 0 errors | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |

The four hidden `render_qa` tests ran in two sittings. `hidden_prepass_leaves_no_holes` and `hidden_stills_hold_the_noir_look` ran just before the commit, on the same source. A restart of the host session cut that run short, so the other two ran on the commit.

No client log from a GPU run contains "validation" or "wgpu error". The Vulkan validation layers were not enabled separately.

## GPU time

Release build, 1920×1080, traveler in the plaza, 300 frames per row, milliseconds. The GPU was at 0% use before and after, with about 10 GB of its memory held by other programs.

| Light | Case | p50 | p95 | Added p95 |
|---|---|---|---|---|
| Midday/Clear | low | 5.88 | 6.04 | |
| | prepass alone | 5.69 | 5.82 | |
| | occlusion and contact shadows | 7.13 | 7.44 | 1.41 over low |
| | full, with lamp glow | 7.48 | 7.68 | 0.24 |
| Night/Rain | low | 6.08 | 6.42 | |
| | prepass alone | 5.75 | 6.04 | |
| | occlusion and contact shadows | 7.16 | 7.31 | 0.89 over low |
| | full, with lamp glow | 7.86 | 8.33 | 1.02 |
| Dusk/Rain | low | 6.46 | 6.54 | |
| | prepass alone | 6.01 | 6.14 | |
| | occlusion and contact shadows | 6.86 | 6.95 | 0.41 over low |
| | full, with lamp glow | 8.08 | 8.38 | 1.42 |

- Limits: 16.6 total p95, 3.0 for shading, 2.0 for glow. All rows pass.
- No row isolates the PBR material, because low detail draws it too. PR 1 measured p95 5.51 to 5.56 at Midday/Clear and 6.08 to 6.15 at Night/Rain in an earlier run. Against that, everything here together, glow included, adds about 2.2.

## Picture

| Check | Traveler | Private local avatar | Limit |
|---|---|---|---|
| Face against background at Night/Rain, face view | 4.32 | 4.96 | at least 1.5 |
| The same, body view | 6.01 | 6.54 | at least 1.5 |
| Clipped pixels, worst of 12 stills | 0.0% | 0.0% | under 1% |
| Near-black pixels, worst of 12 stills | 1.96% | 1.96% | under 15% |
| Lamp highlight on wet cobbles at Dusk/Rain, slide with the camera | 0.361 m | 0.361 m | at least 0.15 m |
| Lamp light on the same cobbles at Midday/Clear | 0.0, no highlight | 0.0, no highlight | under 0.002 |
| Sparkling pixels in a camera pan over wet cobbles | 0.0026% | 0.0026% | under 0.1% |
| Ground 0.1 m from a wall, darkening from occlusion and contact shadows | 30.6%, 17.5% beyond open ground | the same | at least 5% beyond open ground |
| Body in building shade | 36.3% darker | not run | at least 35% |
| Avatar poses with a hole or changed pixel from the prepass | 0 of 18 | not run | 0 |
| Plaza pixels changed by the prepass, four headings | 0, 0, 0, 3 | not run | 20 |

## Callers checked

- `masonry::register`, `soak` and `Weathered` run in the desktop client through `scenery::spawn`. The `look` stills show cobble, brick, plaster, slate and timber dry at noon and wet at dusk.
- `detail::Detail` is reached with F9 and `--detail low`. `timing` draws both presets.
- `hidden_prepass_leaves_no_holes` first failed on `a74d9752`: 11,198 to 27,454 plaza pixels changed with the prepass. Bevy read the masonry normal back from the prepass texture, so the highlight widening took its derivatives across mesh edges and dulled them. `Weathered::specialize` now makes the masonry sample its own normal map. The limit is unchanged.
- `hidden_timing_reads_the_gpu_clock` first failed on the 300 s limit for a whole run. The plan grew from 4 cases to 12, which took 645 s in a debug build. The 300 s limit now applies to each step.
- `silk.wesl` and `silk.rs` match the PR 1 merge. `Cargo.lock`, the manifests, `elnath_core`, `elnath_sim`, `elnath_worldgen`, `elnath_net` and `assets/avatars/` match `origin/main`.

## Limitations

- These were hidden GPU runs on one machine and still images. No one has played this build, and no other GPU was tried.
- Lamps cast no shadows, so their pools and highlights on stone pass through walls.
- Characters and grass take no ambient occlusion or contact shadow.
- Brick adds one entity per forge. To stay under the 120-entity limit, a full 16-lot town has one lamp and one banner fewer than before.
- Timing covers the plaza with one player avatar, not a crowd or another street.
- The private avatar and all captures stay outside the repository.
