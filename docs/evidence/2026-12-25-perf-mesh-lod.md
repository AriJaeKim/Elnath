# Vertex-cache order and distance tiers for avatars and dense props

- Date: 2026-12-25 JST
- Tested commit: `32971a3e1831ce9bb1ee3c6be0de834328a8d426`
- Base: `origin/main` at `436fc0ecb4ec44ce3a887d5b32eca71f45c82a02`
- Host: Windows 11, Ryzen 7 7800X3D, 31.1 GB RAM, RTX 2080 Ti (driver 621.40), Vulkan. Debug build for the default tests and clippy, release build for every GPU run. All GPU runs were hidden.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `_LINK_=-DEBUG:NONE cargo test --locked -p elnath_client -j 1`, unit tests | 461 | 0 | 3: two need Vulkan, one needs an audio output |
| The same run, `motion_qa` | 2 | 0 | 8 need Vulkan |
| The same run, `qa_suite` | 0 | 0 | 3 need Vulkan |
| The same run, `render_qa` | 0 | 0 | 3 need Vulkan |
| Hidden Vulkan: unit test binary, `crowd --ignored --nocapture --test-threads=1` | 2 | 0 | 0 |
| Hidden Vulkan: `qa_suite` binary, `--ignored --exact <test> --test-threads=1` for each test | 3 | 0 | 0 |
| Hidden Vulkan: the same for `render_qa` | 3 | 0 | 0 |
| Hidden Vulkan: the same for `motion_qa` | 8 | 0 | 0 |
| `cargo fmt --all -- --check` | pass, exit 0 | | |
| `cargo clippy --locked -j 4 -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | | |
| `python -I -B -m unittest discover -s tools -p "test_optimize_meshes.py"` | 8 | 0 | 0 |
| `python -I -B tools/optimize_meshes.py --check` on the three bundled VRMs | pass, exit 0 | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B tools/audit_provenance.py` | pass, exit 0: 884 crates, 42 assets, 0 errors | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |

The GPU tests ran one at a time from binaries built with `cargo test --release --locked -p elnath_client -j 1 --no-run`. `mixer_routes_and_mutes_live_sinks`, the audio test, was not run.

`_LINK_=-DEBUG:NONE` skips the PDB file and changes no code. Without it the debug link passed 90% of the host's RAM, even alone, and the RAM guard stopped it repeatedly, at peaks of 91% to 93.8%. One of those links ran beside a release build, which was a scheduling mistake. With it the build peaked at 64.2%.

An earlier full run on `f023348273b3d063f77b31d80feec71b481fd155` also passed every check above. The background test added after it failed 6 of 6 runs there: a tier could be built before or after its mesh was reordered, so its triangles depended on thread timing. The tested commit fixes that.

## Mesh metrics

ACMR is transformed vertices per triangle and ATVR is transformed vertices per vertex, both for a 16-entry FIFO cache. Lower is better. `yura_survives_the_round_trip` and `aster_survives_the_round_trip` print them.

| Avatar | ACMR before | ACMR after | ATVR before | ATVR after | Near triangles | Medium | Far |
|---|---:|---:|---:|---:|---:|---:|---:|
| `yura.vrm` | 1.907 | 0.724 | 3.512 | 1.333 | 867,696 | 217,560 (25.1%) | 72,281 (8.3%) |
| `traveler-layered.vrm` | 1.036 | 0.699 | 1.825 | 1.231 | 74,816 | 26,435 (35.3%) | 13,188 (17.6%) |

## GPU time at 1920×1080

**Crowds.** The hidden crowd tests place bodies 6 to 61.2 m from the camera and run without, with, with and without tiers. Time is frozen and bodies stand in bind pose. The runs without tiers also use the authored index order.

| Crowd | Draws | Triangles | GPU p50, ms | GPU p95, ms | Body pixels off by more than 24 of 255 |
|---|---:|---:|---:|---:|---:|
| 24 travelers, off | 624 | 1,795,584 | 11.28, 11.20 | 11.59, 11.54 | |
| 24 travelers, on | 624 | 655,753 | 10.74, 10.78 | 10.87, 11.07 | 547 of 62,045 |
| 8 Yuras, off | 792 | 6,941,568 | 16.99, 17.13 | 17.46, 17.57 | |
| 8 Yuras, on | 792 | 2,694,320 | 14.76, 14.76 | 15.20, 15.23 | 75 of 23,532 |

**Plaza.** `--render-qa <dir> --render-qa-part timing` with release clients built from the base and from the tested commit, run base, new, new, base. 300 frames per cell. A watcher found no other build or client process during these runs or the crowds. An earlier set was discarded because another session used the GPU.

| Scene | Base p50, ms | New p50, ms | Base p95, ms | New p95, ms |
|---|---:|---:|---:|---:|
| Midday, clear | 7.071, 7.084 | 7.002, 7.034 | 7.346, 7.403 | 7.248, 7.346 |
| Midday, clear, prepass | 7.817, 7.907 | 7.776, 7.788 | 8.095, 8.174 | 8.009, 8.035 |
| Night, rain | 7.979, 8.031 | 7.879, 7.882 | 8.262, 8.229 | 8.123, 8.140 |
| Night, rain, prepass | 8.432, 8.434 | 8.289, 8.300 | 8.729, 8.729 | 8.583, 8.606 |

The mean p50 drops by 0.8% to 1.6%. That is small: the same comparison on the earlier commit gave 1.4% to 2.4% in three scenes and a 0.5% loss in night rain without the prepass. The report has no draw or triangle count for the plaza.

## Replay and pictures

- `--qa-suite` gives BLAKE3 replay digest `6f4733141399b27506ee2102750ae55bd2f31baee4992e31e86b96f378f0cb7b` from the base client and from the tested commit.
- Base against tested commit, 20 views: the `front` views, where the near mesh fills the picture, have 0 pixels off by more than 24 in all four light settings. The other 16 views have 31 to 358 such pixels, inside boxes around residents and the player seen from further away. Two base runs already differ by up to 62.
- The agent compared enlarged crops of those boxes in the four midday views, taken on the earlier commit, and saw no visible change. 17 of the 20 final captures are identical to those, including all midday views, and the other three each differ in one pixel by 1 of 255. The other lights were compared by number only.

## Per-frame allocations

A temporary counting allocator around `switch` found 0 heap allocations over 1,000 frames of 64 bodies: standing still, moving inside the band, and changing tier on every frame. It ran before the commits on the same `switch` code and is not in the repository, so no committed test repeats it.

## Callers checked

- `main` → `MeshLodPlugin`: the plaza captures, `qa_suite`, `render_qa` and `motion_qa` run the shipped client with the plugin. A temporary trace, before the commit, showed 408 plaza props adopted and residents and props changing to the medium and far tiers.
- `adopt_avatars`, `adopt_late`, `adopt_props`, `switch`, `work`: the unit tests in `mesh_lod.rs` and the two crowd tests.
- Background building, used in normal play: `background_building_shows_the_near_mesh_until_the_same_tiers_exist` runs six bodies and compares their meshes with those of blocking mode. It has no GPU run, because the captures build tiers at once.
- `tools/optimize_meshes.py`: command line only, no runtime caller.

## Limitations

- No person played it. Tier changes in motion have not been reviewed by anyone.
- Connected play uses the same plugin and was not checked on a GPU.
- Avatars under `--secondary xpbd` stay at full detail. That branch has no unit test.
- The player's own avatar stays at full detail, because the camera stops at 13 m.
- A far tier keeps the soft-tissue pose of the moment it was built, and soft tissue keeps uploading its near mesh meanwhile.
- A prop's entity scale is not part of the error limits.
- `gltfpack` is not installed on this host. `--optimize` was tested with a stand-in only.
